//! Single-source declarative Ontology, Event Bus, Resource Lease, and Config Schema tables.
//!
//! Drives runtime SSE event routing (`bumps_tasks_version`, `ui_delta_action`), `/api/system/ui-schema`
//! introspection, and deterministic zero-drift generation of `.tables/{objects,relations,events,resources}.md`.

use ha_types::table_select::{select, try_select};
use pipeline_runtime::ontology::{ObjectRule, Ontology, Ownership, RelationRule};
use serde_json::{json, Value};
use std::sync::OnceLock;

/// Vertical ontology layer: base governance, durable ledgers, execution, and peripheral channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OntologyLayer {
    L0Base,
    L1Ledger,
    L2Execution,
    L3Peripheral,
}

impl OntologyLayer {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::L0Base => "L0Base",
            Self::L1Ledger => "L1Ledger",
            Self::L2Execution => "L2Execution",
            Self::L3Peripheral => "L3Peripheral",
        }
    }
}

/// One first-class Subject: a horizontal responsibility domain with one runtime owner module.
#[derive(Debug, Clone, Copy)]
pub struct OntologySubjectRow {
    pub id: &'static str,
    pub layer: OntologyLayer,
    pub owner_module: &'static str,
    pub responsibility: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct OntologyObjectRow {
    pub object: &'static str,
    pub subject_id: &'static str,
    pub layer: &'static str,
    pub id_field: &'static str,
    pub authority_store: &'static str,
    pub derived_views: &'static str,
    pub owner: &'static str,
    pub stateful: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct OntologyRelationRow {
    pub id: &'static str,
    pub from: &'static str,
    pub relation: &'static str,
    pub to: &'static str,
    pub cardinality: &'static str,
    pub direction: &'static str,
    pub cascade: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct RuntimeEventRow {
    pub event: &'static str,
    pub mode: &'static str,
    pub producer: &'static str,
    pub consumer: &'static str,
    pub target_op: &'static str,
    pub coalesce: &'static str,
    pub on_failure: &'static str,
    pub bumps_tasks_version: bool,
    pub ui_delta_action: Option<&'static str>,
    pub source: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct RuntimeResourceRow {
    pub resource: &'static str,
    pub owner: &'static str,
    pub concurrency_rule: &'static str,
    pub acquire_at: &'static str,
    pub release_at: &'static str,
    pub recovery: &'static str,
    pub source: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct RuntimeConfigKeyRow {
    pub key: &'static str,
    pub value_type: &'static str,
    pub source_priority: &'static str,
    pub default_val: &'static str,
    pub hot_reload: bool,
    pub sensitive: &'static str,
    pub source: &'static str,
}

/// Object rows take their Subject row by value so `subject_id` and `layer` cannot drift apart.
const fn obj(
    object: &'static str,
    subject: OntologySubjectRow,
    id_field: &'static str,
    authority_store: &'static str,
    derived_views: &'static str,
    owner: &'static str,
    stateful: bool,
) -> OntologyObjectRow {
    OntologyObjectRow {
        object,
        subject_id: subject.id,
        layer: subject.layer.as_str(),
        id_field,
        authority_store,
        derived_views,
        owner,
        stateful,
    }
}

const fn rel(
    id: &'static str,
    from: &'static str,
    relation: &'static str,
    to: &'static str,
    cardinality: &'static str,
    direction: &'static str,
    cascade: &'static str,
) -> OntologyRelationRow {
    OntologyRelationRow {
        id,
        from,
        relation,
        to,
        cardinality,
        direction,
        cascade,
    }
}

#[allow(clippy::too_many_arguments)]
const fn ev(
    event: &'static str,
    mode: &'static str,
    producer: &'static str,
    consumer: &'static str,
    target_op: &'static str,
    coalesce: &'static str,
    on_failure: &'static str,
    bumps_tasks_version: bool,
    ui_delta_action: Option<&'static str>,
    source: &'static str,
) -> RuntimeEventRow {
    RuntimeEventRow {
        event,
        mode,
        producer,
        consumer,
        target_op,
        coalesce,
        on_failure,
        bumps_tasks_version,
        ui_delta_action,
        source,
    }
}

const fn subject(
    id: &'static str,
    layer: OntologyLayer,
    owner_module: &'static str,
    responsibility: &'static str,
) -> OntologySubjectRow {
    OntologySubjectRow { id, layer, owner_module, responsibility }
}

const S1: OntologySubjectRow = subject("S1_WORKSPACE_GOVERNANCE", OntologyLayer::L0Base, "crates/ha-runtime/src/subjects/s1_governance.rs", "workspace scope, sandbox grants, kernel config and runtime policy authority");
const S2: OntologySubjectRow = subject("S2_ARCHIVE", OntologyLayer::L1Ledger, "crates/ha-runtime/src/subjects/s2_archive.rs", "Bug/Feature business archive and final resolution");
const S3: OntologySubjectRow = subject("S3_COMMITMENT", OntologyLayer::L1Ledger, "crates/ha-runtime/src/subjects/s3_commitment.rs", "cross-principal Ticket commitments and settlement");
const S4: OntologySubjectRow = subject("S4_EXECUTION", OntologyLayer::L2Execution, "crates/ha-runtime/src/subjects/s4_execution.rs", "Task execution goal, owner, admission and lifecycle");
const S5: OntologySubjectRow = subject("S5_TURN_VERIFICATION", OntologyLayer::L2Execution, "crates/ha-runtime/src/subjects/s5_turn_verification.rs", "inference turns, tool steps and delivery review evidence");
const S6: OntologySubjectRow = subject("S6_ESCALATION_INTAKE", OntologyLayer::L2Execution, "crates/ha-runtime/src/subjects/s6_escalation_intake.rs", "approvals, inbox intake and queued human/agent input");
const S7: OntologySubjectRow = subject("S7_PATROL_TELEMETRY", OntologyLayer::L3Peripheral, "crates/ha-runtime/src/subjects/s7_patrol_telemetry.rs", "patrol jobs, timers, watchdogs and system telemetry");
const S8: OntologySubjectRow = subject("S8_KNOWLEDGE_DESIGN", OntologyLayer::L3Peripheral, "crates/ha-runtime/src/subjects/s8_knowledge_design.rs", "memory, design sessions and code/error knowledge");
const S9: OntologySubjectRow = subject("S9_EDGE_CHANNELS", OntologyLayer::L3Peripheral, "crates/ha-runtime/src/subjects/s9_edge_channels.rs", "cluster nodes, gateways, browser and remote edge channels");

// @table:decisions module=objects object=OntologySubject
pub static ONTOLOGY_SUBJECTS_TABLE: &[OntologySubjectRow] = &[
    subject("S1_WORKSPACE_GOVERNANCE", OntologyLayer::L0Base, "crates/ha-runtime/src/subjects/s1_governance.rs", "workspace scope, sandbox grants, kernel config and runtime policy authority"),
    subject("S2_ARCHIVE", OntologyLayer::L1Ledger, "crates/ha-runtime/src/subjects/s2_archive.rs", "Bug/Feature business archive and final resolution"),
    subject("S3_COMMITMENT", OntologyLayer::L1Ledger, "crates/ha-runtime/src/subjects/s3_commitment.rs", "cross-principal Ticket commitments and settlement"),
    subject("S4_EXECUTION", OntologyLayer::L2Execution, "crates/ha-runtime/src/subjects/s4_execution.rs", "Task execution goal, owner, admission and lifecycle"),
    subject("S5_TURN_VERIFICATION", OntologyLayer::L2Execution, "crates/ha-runtime/src/subjects/s5_turn_verification.rs", "inference turns, tool steps and delivery review evidence"),
    subject("S6_ESCALATION_INTAKE", OntologyLayer::L2Execution, "crates/ha-runtime/src/subjects/s6_escalation_intake.rs", "approvals, inbox intake and queued human/agent input"),
    subject("S7_PATROL_TELEMETRY", OntologyLayer::L3Peripheral, "crates/ha-runtime/src/subjects/s7_patrol_telemetry.rs", "patrol jobs, timers, watchdogs and system telemetry"),
    subject("S8_KNOWLEDGE_DESIGN", OntologyLayer::L3Peripheral, "crates/ha-runtime/src/subjects/s8_knowledge_design.rs", "memory, design sessions and code/error knowledge"),
    subject("S9_EDGE_CHANNELS", OntologyLayer::L3Peripheral, "crates/ha-runtime/src/subjects/s9_edge_channels.rs", "cluster nodes, gateways, browser and remote edge channels"),
    subject("S10_PROVIDER_ROUTING", OntologyLayer::L0Base, "crates/ha-runtime/src/subjects/s10_provider_routing.rs", "provider pool selection, wire protocol routing, circuit-breaker and failover probe policy"),
    subject("S11_PROJECTION", OntologyLayer::L3Peripheral, "crates/ha-runtime/src/subjects/s11_projection.rs", "read-model projection for board lanes, project center summaries and bug views"),
];

// @table:decisions module=objects object=OntologyObject
pub static ONTOLOGY_OBJECTS_TABLE: &[OntologyObjectRow] = &[
    obj("Bug", S2, "bugId", "~/.humanagent/bugs.jsonl", "ProjectedBug, Board, API /api/bugs (invalidate on bug.*)", "crates/ha-runtime/src/bugs.rs", true),
    obj("Ticket", S3, "ticketId", "~/.humanagent/tickets.jsonl", "AgentState.tickets, Board (invalidate on ticket.*)", "crates/ha-runtime/src/tickets.rs", true),
    obj("Task", S4, "taskId", "~/.humanagent/tasks/<id>/journal.jsonl", "RuntimeState.tasks, st.queue, st.active, tasks_version (invalidate on task.*)", "crates/ha-runtime/src/task_lifecycle", true),
    obj("Turn", S5, "turnId", "~/.humanagent/tasks/<id>/trace.jsonl & live-turn-context.json", "LiveTurnContext, agy-session.json (finalize_turn releases st.active)", "crates/ha-runtime/src/turn_loop", true),
    obj("ReviewReceipt", S5, "receiptId", "~/.humanagent/tasks/<id>/journal.jsonl & ~/.humanagent/reviews/*.md", "TaskSnapshot.review_receipts, TicketRecord.review_receipts", "crates/ha-runtime/src/review_gate.rs", false),
    obj("Approval", S6, "approvalId", "task journal pendingApproval", "/api/approvals/inbox, TaskSnapshot.pending_approval", "crates/ha-runtime/src/escalation", true),
    obj("InboxItem", S6, "itemId", "~/.humanagent/agent-inbox.json", "RuntimeState.agent_inbox (invalidate on inbox.*)", "crates/ha-runtime/src/inbox.rs", true),
    obj("DesignSession", S8, "designId", "~/.humanagent/designs/<id>.json & <id>/design.md", "GET /api/query/design/list, DesignRound view & revisions/v*.diff", "crates/ha-runtime/src/design.rs", true),
    obj("MemoryEntry", S8, "id", "~/.humanagent/memory/pending.jsonl, memory-approvals.jsonl & MEMORY.md", "/api/memory/pending, GET /api/query/memory/reconcile & search-routes.json", "crates/ha-runtime/src/memory", true),
    obj("PatrolEvent", S7, "key", "~/.humanagent/patrol-event-pool.json & patrol-silence.json", "PatrolComparator diff gate, Priority Inbox", "crates/ha-runtime/src/patrol_pool.rs", true),
    obj("PatrolJob", S7, "jobId", "~/.humanagent/patrol-jobs.json & patrol-subscriptions.json", "RuntimeState.patrol_jobs, GET /api/query/patrol/jobs", "crates/ha-runtime/src/patrol_jobs.rs", true),
    obj("PendingTimer", S7, "timerId", "~/.humanagent/pending-timers.json", "RuntimeState.pending_timers (fires timer.fired)", "crates/ha-runtime/src/patrol_timer_runtime/timers.rs", true),
    obj("WatchdogWokenState", S7, "taskOrReviewKey", "~/.humanagent/watchdog-woken-state.json", "RuntimeState.patrol_woken_parents dedupe gate", "crates/ha-runtime/src/patrol_timer_runtime/watchdog", true),
    obj("AutoDispatchState", S2, "projectId", "~/.humanagent/auto-dispatch-state.json", "GET /api/query/bug/auto-dispatch-status cooldown gate", "crates/ha-runtime/src/bugs.rs", true),
    obj("ClusterNodeState", S9, "nodeId", "~/.humanagent/cluster-state.json & node.json", "RuntimeState.cluster, GET /api/query/cluster/status", "crates/ha-runtime/src/cluster", true),
    obj("PauseAndGateState", S4, "scopeKey", "~/.humanagent/inference-pause.json, paused-tasks.json & startup-history.json", "RuntimeState.inference_pause & startup_inference_gate", "crates/ha-runtime/src/pause_control.rs", true),
    obj("QueuedPrompt", S6, "id", "~/.humanagent/queued-prompts.json", "RuntimeState.queued_prompts, GET /api/query/chat/queue", "crates/ha-runtime/src/workspace", true),
    obj("RuntimeGovernanceState", S1, "scopeKey", "~/.humanagent/runtime-settings.json, safety-guard.json, permissions-setup.json & memory-audit/policy-mutations.jsonl", "RuntimeState.{sandbox_mode,safety_guard,policy_overrides}", "crates/ha-runtime/src/lib.rs", true),
    obj("PowerAndMetricsState", S7, "epochMs", "~/.humanagent/power-mode.json & stats/", "RuntimeState.{power_mode,latest_system_metrics}", "crates/ha-runtime/src/system_metrics.rs", true),
    obj("MachineVault", S9, "deviceKey", "~/.humanagent/security/machine-vault.json", "RedactedMachineVaultEntry, GET /api/query/vault/list", "crates/ha-operators/src/vault_op.rs", false),
    obj("Gateway", S9, "instanceId", "~/.humanagent/qqbot/state/{gateway-status,credentials,active-bot,bot-profiles,target,pairing,qr-session,ref-index}.json & {inbox,send-receipts}.jsonl", "GET /api/query/qqbot/status & native WebSocket channel state", "crates/ha-runtime/src/qqbot_native.rs", true),
    obj("BrowserArbitrator", S9, "sessionId", "RuntimeState.browser_bridge.sessions", "zterm input gate, /api/browser/nodes", "crates/ha-runtime/src/browser_bridge", true),
    obj("Workspace", S1, "projectId", "~/.humanagent/workspaces.json", "RuntimeState.workspaces, Agent project scope", "crates/ha-runtime/src/workspace", false),
    obj("MemoryReconcileLedger", S8, "conflictId", "~/.humanagent/memory/reconcile.jsonl & memory-audit/deferred-failures.jsonl", "GET /api/query/memory/reconcile conflict adjudication & deferred retries", "crates/ha-runtime/src/memory/reconcile.rs", true),
    obj("DaemonReleaseManifest", S9, "releaseId", "~/.humanagent/releases/manifest.json & releases/artifacts/", "GET /api/daemon/update/status, pendingRelease & LKG rollback chain", "crates/ha-server/src/daemon/ota_upgrade.rs", true),
    obj("KernelTomlConfig", S1, "sectionKey", "~/.humanagent/config.toml & internal.toml", "RuntimeState.{provider_pool,subagent_defaults,default_provider_id}", "crates/ha-config/src/loader", false),
    obj("CodeIntelAndErrorSamples", S8, "sampleId", "~/.humanagent/index/code-intel.jsonl & error-samples/index.jsonl", "In-process code.query symbol index & redacted terminal error samples", "crates/ha-operators/src/error_sample_op.rs", false),
    obj("AgentAllowedPathsAndNicknames", S1, "agentOrNodeKey", "~/.humanagent/agents/<key>/allowed-paths.json & node-nicknames.json", "/api/agents/{key}/paths sandbox grants & cluster node labels", "crates/ha-runtime/src/workspace/sync.rs", false),
];

// @table:relations module=relations object=OntologyRelation
pub static ONTOLOGY_RELATIONS_TABLE: &[OntologyRelationRow] = &[
    rel("workspace_scopes_bug", "Workspace", "scopes", "Bug", "0..*", "downward", "project_scoped_isolation"),
    rel("workspace_scopes_ticket", "Workspace", "scopes", "Ticket", "0..*", "downward", "project_scoped_isolation"),
    rel("autodispatch_throttles_bug", "AutoDispatchState", "throttles", "Bug", "0..*", "downward", "persisted_cooldown_and_backpressure"),
    rel("bug_dispatches_ticket", "Bug", "dispatches", "Ticket", "0..*", "downward", "block_close_while_active_ticket"),
    rel("ticket_binds_task", "Ticket", "binds", "Task", "0..*", "downward", "reconcile_on_task_terminal"),
    rel("task_tracks_bug", "Task", "tracks", "Bug", "0..*", "downward", "durable_task_created_bug_ids"),
    rel("task_evidences_review_receipt", "Task", "evidences", "ReviewReceipt", "0..*", "downward", "immutable_standalone_md_review_receipt"),
    rel("task_spawns_task", "Task", "spawns", "Task", "0..*", "downward", "parent_close_requires_no_live_children"),
    rel("task_executes_turn", "Task", "executes", "Turn", "1..*", "downward", "finalize_turn_releases_active_lock"),
    rel("task_requests_approval", "Task", "requests", "Approval", "0..1", "upward", "approval_resolve_requeues_task"),
    rel("pending_timer_wakes_task", "PendingTimer", "wakes", "Task", "0..1", "downward", "fire_once_and_reopen_if_needed"),
    rel("watchdog_dedupes_task", "WatchdogWokenState", "dedupes", "Task", "0..*", "downward", "suppress_duplicate_anomaly_wakeup"),
    rel("pause_gates_task", "PauseAndGateState", "gates", "Task", "0..*", "downward", "freeze_queue_admission_while_paused"),
    rel("queued_prompt_flushes_to_task", "QueuedPrompt", "flushes_to", "Task", "0..1", "downward", "drain_when_explicit_agent_idle"),
    rel("patrol_job_produces_event", "PatrolJob", "produces", "PatrolEvent", "0..*", "downward", "scheduled_probe_ingestion"),
    rel("patrol_event_enqueues_inbox", "PatrolEvent", "enqueues", "InboxItem", "0..*", "downward", "silence_window_and_diff_gate"),
    rel("inbox_item_wakes_task", "InboxItem", "wakes", "Task", "0..1", "downward", "claim_and_complete_with_task"),
    rel("design_session_produces_bug", "DesignSession", "produces", "Bug", "0..*", "downward", "explicit_convert_to_bug_only"),
    rel("memory_entry_reconciles_bug", "MemoryEntry", "reconciles", "Bug", "0..*", "downward", "human_adjudication_only"),
    rel("cluster_node_routes_ticket", "ClusterNodeState", "routes", "Ticket", "0..*", "bidirectional", "durable_outbox_cross_machine_relay"),
];

const fn rel_rule(
    from: &'static str,
    relation: &'static str,
    to: &'static str,
    cardinality: &'static str,
    direction: &'static str,
) -> RelationRule {
    RelationRule {
        from,
        relation,
        to,
        cardinality,
        direction,
    }
}

const HA_EXTRA_RELATION_SPECS: &[(&str, &str, &str, &str, &str)] = &[
    // Downward ownership edges (`Ownership::load` requires relation="owns", direction="downward", start=0)
    ("Workspace", "owns", "Bug", "0..*", "downward"),
    ("Workspace", "owns", "Ticket", "0..*", "downward"),
    ("Workspace", "owns", "Task", "0..*", "downward"),
    ("Workspace", "owns", "DesignSession", "0..*", "downward"),
    ("Workspace", "owns", "PatrolJob", "0..*", "downward"),
    ("Bug", "owns", "Ticket", "0..*", "downward"),
    ("Ticket", "owns", "Task", "0..*", "downward"),
    ("Task", "owns", "Turn", "0..*", "downward"),
    ("Task", "owns", "ReviewReceipt", "0..*", "downward"),
    ("Task", "owns", "Approval", "0..1", "downward"),
    ("Task", "owns", "Board", "0..1", "downward"),
    ("PatrolJob", "owns", "PatrolEvent", "0..*", "downward"),
    ("MemoryEntry", "owns", "MemoryReconcileLedger", "0..*", "downward"),
    // Cross-object coupling relation projections
    ("Bug", "spawns", "Ticket", "0..*", "downward"),
    ("Task", "tracks_archive", "Bug", "0..*", "downward"),
    ("Ticket", "carried_by", "Task", "0..*", "downward"),
    ("Task", "mints_evidence", "ReviewReceipt", "0..*", "downward"),
    ("Task", "projects_to", "Board", "0..1", "downward"),
];

const HA_OBJECT_RULES_LEN: usize = ONTOLOGY_OBJECTS_TABLE.len() + 1;
const HA_RELATION_RULES_LEN: usize =
    ONTOLOGY_RELATIONS_TABLE.len() + HA_EXTRA_RELATION_SPECS.len();

const fn compile_ha_object_rules() -> [ObjectRule; HA_OBJECT_RULES_LEN] {
    let mut out = [const {
        ObjectRule::new(
            "Board",
            "boardId",
            "~/.humanagent/tasks/<id>/board.jsonl",
            "BoardLane, GET /api/query/board/read",
            "crates/ha-runtime/src/swarm_board.rs",
            false,
        )
    }; HA_OBJECT_RULES_LEN];
    let mut i = 0;
    while i < ONTOLOGY_OBJECTS_TABLE.len() {
        let r = ONTOLOGY_OBJECTS_TABLE[i];
        out[i] = ObjectRule::new(
            r.object,
            r.id_field,
            r.authority_store,
            r.derived_views,
            r.owner,
            r.stateful,
        );
        i += 1;
    }
    out
}

const fn compile_ha_relation_rules() -> [RelationRule; HA_RELATION_RULES_LEN] {
    let mut out = [const { rel_rule("Task", "projects_to", "Board", "0..1", "downward") };
        HA_RELATION_RULES_LEN];
    let mut i = 0;
    while i < ONTOLOGY_RELATIONS_TABLE.len() {
        let r = ONTOLOGY_RELATIONS_TABLE[i];
        out[i] = rel_rule(r.from, r.relation, r.to, r.cardinality, r.direction);
        i += 1;
    }
    let mut j = 0;
    while j < HA_EXTRA_RELATION_SPECS.len() {
        let (from, relation, to, cardinality, direction) = HA_EXTRA_RELATION_SPECS[j];
        out[ONTOLOGY_RELATIONS_TABLE.len() + j] =
            rel_rule(from, relation, to, cardinality, direction);
        j += 1;
    }
    out
}

const HA_OBJECT_RULES_BUF: [ObjectRule; HA_OBJECT_RULES_LEN] = compile_ha_object_rules();
const HA_RELATION_RULES_BUF: [RelationRule; HA_RELATION_RULES_LEN] = compile_ha_relation_rules();

/// Single authoritative `pipeline_runtime::ontology::ObjectRule` catalog projected at compile time
/// directly from `ONTOLOGY_OBJECTS_TABLE` plus the derived read-only `Board` projection target.
pub const HA_OBJECT_RULES: &[ObjectRule] = &HA_OBJECT_RULES_BUF;

/// Single authoritative `pipeline_runtime::ontology::RelationRule` catalog projected at compile time
/// directly from `ONTOLOGY_RELATIONS_TABLE` plus downward `owns` and cross-object coupling edges.
pub const HA_RELATION_RULES: &[RelationRule] = &HA_RELATION_RULES_BUF;

/// Returns the single compiled `pipeline_runtime::ontology::Ontology` catalog for HumanAgent.
pub fn ha_ontology() -> &'static Ontology<'static> {
    static ONTOLOGY: OnceLock<Ontology<'static>> = OnceLock::new();
    ONTOLOGY.get_or_init(|| {
        Ontology::load(HA_OBJECT_RULES, HA_RELATION_RULES)
            .expect("HA_OBJECT_RULES and HA_RELATION_RULES must form a valid Ontology")
    })
}

/// Validates every downward `"owns"` edge in `HA_RELATION_RULES` via `Ownership::load`
/// and verifies every declared relation edge accepts its declared minimum cardinality via `Relation::check`.
pub fn validate_ha_ontology_ownerships() -> Result<(), &'static str> {
    let ontology = ha_ontology();
    for rule in HA_RELATION_RULES {
        let rel = ontology.relation(rule.from, rule.relation, rule.to)?;
        let min_count = rule
            .cardinality
            .split_once("..")
            .and_then(|(min, _)| min.parse::<usize>().ok())
            .ok_or("ONTOLOGY_INVALID_CARDINALITY")?;
        rel.check(rule.direction, min_count)?;
        if rule.relation == "owns" {
            let _ = Ownership::load(HA_OBJECT_RULES, HA_RELATION_RULES, rule.from, rule.to)?;
        }
    }
    Ok(())
}

// @table:decisions module=events object=RuntimeEvent
pub static RUNTIME_EVENTS_TABLE: &[RuntimeEventRow] = &[
    ev("task.queued", "async_queue", "TaskLifecycle", "DagScheduler", "StartExecution", "queue_dedup", "keep_queued", true, Some("patch_task"), "crates/ha-runtime/src/task_lifecycle/mod.rs"),
    ev("task.completed", "sync", "TurnLoop", "DagScheduler", "ReevaluateDeps", "none", "log_explicit", true, Some("patch_task"), "crates/ha-runtime/src/task_lifecycle/mod.rs"),
    ev("ticket.watchdog_tick", "timer", "PatrolTimer", "TicketHolderWatchdog", "WakeHolder", "cooldown_180s", "report_to_ceo", false, None, "crates/ha-runtime/src/patrol_timer_runtime/watchdog/anomaly_repair.rs"),
    ev("patrol.event_ingested", "async_queue", "PatrolPool", "PatrolComparator", "EnqueueInbox", "fingerprint_diff", "persist_pool", false, None, "crates/ha-runtime/src/patrol_pool.rs"),
    ev("system.boot_recovery", "boot", "KernelRuntime", "BootRecoveryPlanner", "ResumeOrWake", "once_per_boot", "mark_stopped", false, None, "crates/ha-runtime/src/lib.rs"),
    ev("task.created", "sse", "TaskLifecycle", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/task_lifecycle/create.rs"),
    ev("task.updated", "sse", "TaskLifecycle", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/task_lifecycle/transitions.rs"),
    ev("task.model_switched", "sse", "SwarmBoard", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/swarm_board.rs"),
    ev("swarm.board_message", "sse", "SwarmBoard", "WebUI", "RefreshSwarmBoard", "seq", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/swarm_board.rs"),
    ev("task.started", "sse", "TurnLoop", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/turn_loop/mod.rs"),
    ev("task.resumed", "sse", "TaskLifecycle", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/task_lifecycle/transitions.rs"),
    ev("task.reopened", "sse", "TaskLifecycle", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/task_lifecycle/transitions.rs"),
    ev("task.stopped", "sse", "TaskLifecycle", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/task_lifecycle/transitions.rs"),
    ev("task.closed", "sse", "TaskArchive", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/task_archive.rs"),
    ev("task.retry", "sse", "TurnStream", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/turn_loop/stream/http_sse.rs"),
    ev("task.escalation", "sse", "Escalation", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/escalation/approval.rs"),
    ev("task.stalled", "sse", "StallWatchdog", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/patrol_timer_runtime/watchdog/stall_detect.rs"),
    ev("task.stall_self_wake", "sse", "StallWatchdog", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/patrol_timer_runtime/watchdog/stall_detect.rs"),
    ev("task.state_anomaly", "sse", "AnomalyRepair", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/lib.rs"),
    ev("task.child_abnormal", "sse", "AnomalyRepair", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/patrol_timer_runtime/watchdog/anomaly_repair.rs"),
    ev("task.review_wakeup", "sse", "AnomalyRepair", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/patrol_timer_runtime/watchdog/anomaly_repair.rs"),
    ev("approval.audit.started", "sse", "Escalation", "WebUI", "RefreshInbox", "tasks_version", "sse_reconnect", true, Some("refresh_active_module"), "crates/ha-runtime/src/escalation/mod.rs"),
    ev("approval.audit.completed", "sse", "Escalation", "WebUI", "RefreshInbox", "tasks_version", "sse_reconnect", true, Some("refresh_active_module"), "crates/ha-runtime/src/escalation/mod.rs"),
    ev("timer.fired", "sse", "PatrolTimer", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/patrol_timer_runtime/timers.rs"),
    ev("model.text", "sse", "TurnStream", "WebUI", "AppendDelta", "none", "drop_on_lag", false, Some("refresh_live_journal"), "crates/ha-runtime/src/agy_backend/mod.rs"),
    ev("tool.started", "sse", "TurnToolExec", "WebUI", "ShowToolActivity", "none", "drop_on_lag", false, Some("refresh_live_journal"), "crates/ha-runtime/src/agy_backend/mod.rs"),
    ev("tool.completed", "sse", "TurnToolExec", "WebUI", "FinishToolActivity", "none", "drop_on_lag", false, Some("refresh_live_journal"), "crates/ha-runtime/src/turn_loop/tool_exec.rs"),
    ev("dag.reevaluated", "sse", "ReviewGate", "WebUI", "RefreshDag", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/review_gate.rs"),
    ev("ticket.created", "sse", "TicketStore", "WebUI", "RefreshActiveModule", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/tickets.rs"),
    ev("ticket.updated", "sse", "TicketStore", "WebUI", "RefreshActiveModule", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/tickets.rs"),
    ev("bug.created", "sse", "BugStore", "WebUI", "RefreshBoard", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/bugs.rs"),
    ev("bug.updated", "sse", "BugStore", "WebUI", "RefreshBoard", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/bugs.rs"),
    ev("bug.reopened", "sse", "BugStore", "WebUI", "RefreshBoard", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/bugs.rs"),
    ev("design.updated", "sse", "DesignRoom", "WebUI", "RefreshDesign", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/design.rs"),
    ev("design.approved", "sse", "DesignRoom", "WebUI", "RefreshDesign", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/design.rs"),
    ev("inbox.updated", "sse", "AgentInbox", "WebUI", "RefreshInbox", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/inbox.rs"),
    ev("memory.reconcile.started", "sse", "MemoryReconciler", "WebUI", "RefreshMemory", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/memory/reconcile.rs"),
    ev("memory.reconcile.completed", "sse", "MemoryReconciler", "WebUI", "RefreshMemory", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/memory/reconcile.rs"),
    ev("memory.reconcile.resolved", "sse", "MemoryReconciler", "WebUI", "RefreshMemory", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/memory/reconcile.rs"),
    ev("chat.message", "sse", "ChatProjection", "WebUI", "AppendChat", "seq", "sse_reconnect", false, Some("refresh_chat"), "crates/ha-runtime/src/projection.rs"),
    ev("intake.updated", "sse", "IntakeRouter", "WebUI", "PatchTask", "tasks_version", "sse_reconnect", true, Some("patch_task"), "crates/ha-runtime/src/intake.rs"),
    ev("chat.queue.updated", "sse", "WorkspaceSync", "WebUI", "RefreshChatQueue", "none", "sse_reconnect", false, Some("refresh_chat_queue"), "crates/ha-runtime/src/workspace/sync.rs"),
    ev("comm.message", "sse", "WorkspaceSync", "WebUI", "AppendComm", "none", "sse_reconnect", false, Some("refresh_chat"), "crates/ha-runtime/src/workspace/sync.rs"),
    ev("workspace.updated", "sse", "WorkspaceSync", "WebUI", "RefreshWorkspaces", "none", "sse_reconnect", false, Some("refresh_workspaces"), "crates/ha-runtime/src/workspace/sync.rs"),
    ev("workspaces.updated", "sse", "WorkspaceSync", "WebUI", "RefreshWorkspaces", "none", "sse_reconnect", false, Some("refresh_workspaces"), "crates/ha-runtime/src/workspace/sync.rs"),
    ev("policy_table.updated", "sse", "PolicyGovernance", "WebUI", "RefreshActiveModule", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/lib.rs"),
    ev("policy_table.reset", "sse", "PolicyGovernance", "WebUI", "RefreshActiveModule", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/lib.rs"),
    ev("safety_guard.updated", "sse", "SafetyGuard", "WebUI", "RefreshSettings", "none", "sse_reconnect", false, None, "crates/ha-runtime/src/lib.rs"),
    ev("settings.updated", "sse", "WorkspaceSync", "WebUI", "RefreshSettings", "none", "sse_reconnect", false, None, "crates/ha-runtime/src/workspace/sync.rs"),
    ev("config.updated", "sse", "KernelRuntime", "WebUI", "RefreshSettings", "none", "sse_reconnect", false, None, "crates/ha-runtime/src/lib.rs"),
    ev("patrol.jobs_updated", "sse", "PatrolJobs", "WebUI", "RefreshPatrol", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/patrol_jobs.rs"),
    ev("patrol.sources_updated", "sse", "PatrolPool", "WebUI", "RefreshPatrol", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/patrol_pool.rs"),
    ev("patrol.silence_updated", "sse", "PatrolPool", "WebUI", "RefreshPatrol", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/patrol_pool.rs"),
    ev("patrol.wakeup", "sse", "AnomalyRepair", "WebUI", "RefreshPatrol", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/patrol_timer_runtime/watchdog/anomaly_repair.rs"),
    ev("providers.updated", "sse", "ProviderRouter", "WebUI", "RefreshProviders", "none", "sse_reconnect", false, None, "crates/ha-runtime/src/provider_router.rs"),
    ev("provider.health", "sse", "ProviderHealth", "WebUI", "RefreshProviders", "none", "sse_reconnect", false, None, "crates/ha-runtime/src/provider_health.rs"),
    ev("provider.error_reported", "sse", "ClusterSync", "WebUI", "NotifyProviderError", "none", "sse_reconnect", false, None, "crates/ha-runtime/src/cluster/sync.rs"),
    ev("cluster.updated", "sse", "ClusterSync", "WebUI", "RefreshCluster", "none", "sse_reconnect", false, Some("refresh_workspaces"), "crates/ha-runtime/src/cluster/sync.rs"),
    ev("qqbot.inbound", "sse", "QqbotBridge", "WebUI", "RefreshGateway", "none", "sse_reconnect", false, Some("refresh_chat"), "crates/ha-runtime/src/qqbot.rs"),
    ev("zterm.auth_changed", "sse", "ZtermBridge", "WebUI", "RefreshZterm", "none", "sse_reconnect", false, None, "crates/ha-runtime/src/zterm_bridge.rs"),
    ev("vault.credential_required", "sse", "RemoteMgmt", "WebUI", "OpenVaultModal", "device_key", "sse_reconnect", false, None, "crates/ha-runtime/src/dispatch/edge_tools.rs"),
    ev("system.power_mode", "sse", "SystemMetrics", "WebUI", "RefreshPowerMode", "none", "sse_reconnect", false, None, "crates/ha-runtime/src/system_metrics.rs"),
    ev("runtime.pause_updated", "sse", "PauseControl", "WebUI", "RefreshPauseState", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/pause_control.rs"),
    ev("runtime.agent_stopped", "sse", "TaskLifecycle", "WebUI", "RefreshAgentState", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/task_lifecycle/transitions.rs"),
    ev("runtime.emergency_stop", "sse", "TaskLifecycle", "WebUI", "RefreshRuntime", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/task_lifecycle/transitions.rs"),
    ev("runtime.resumed_all", "sse", "TaskLifecycle", "WebUI", "RefreshRuntime", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/task_lifecycle/transitions.rs"),
    ev("runtime.startup_gate_updated", "sse", "KernelRuntime", "WebUI", "RefreshStartupGate", "none", "sse_reconnect", false, Some("refresh_active_module"), "crates/ha-runtime/src/lib.rs"),
    ev("runtime.storage_heavy_logs_pruning", "sse", "TaskArchive", "WebUI", "NotifyStoragePrune", "none", "sse_reconnect", false, None, "crates/ha-runtime/src/task_archive.rs"),
    ev("runtime.storage_backup_required", "sse", "TaskArchive", "WebUI", "NotifyStorageBackup", "none", "sse_reconnect", false, None, "crates/ha-runtime/src/task_archive.rs"),
    ev("daemon.freeze_complete", "sse", "PauseControl", "OtaUpgrader", "ProceedRestart", "once", "timeout_abort", false, None, "crates/ha-runtime/src/pause_control.rs"),
    ev("daemon.update_ready", "sse", "NodeProxy", "WebUI", "ShowUpdateBanner", "version", "sse_reconnect", false, None, "crates/ha-server/src/node_proxy/sse_proxy.rs"),
    ev("daemon.restarting", "sse", "NodeProxy", "WebUI", "AwaitReconnect", "once", "sse_reconnect", false, None, "crates/ha-server/src/node_proxy/sse_proxy.rs"),
    ev("daemon.lkg_promoted", "sse", "DaemonMain", "WebUI", "RefreshReleaseState", "once", "log_only", false, None, "crates/ha-server/src/main.rs"),
];

// @table:decisions module=resources object=RuntimeResource
pub static RUNTIME_RESOURCES_TABLE: &[RuntimeResourceRow] = &[
    RuntimeResourceRow {
        resource: "st.active",
        owner: "Task",
        concurrency_rule: "max_workers >= 2; explicit/ceo=1",
        acquire_at: "drain_queue pop",
        release_at: "ActiveTaskGuard drop / finalize_turn",
        recovery: "boot clear stale lease",
        source: "crates/ha-runtime/src/task_lifecycle/mod.rs",
    },
    RuntimeResourceRow {
        resource: "st.abort_txs",
        owner: "Turn",
        concurrency_rule: "1 active cancel sender per taskId",
        acquire_at: "run_task entry",
        release_at: "finalize_turn / stop_task",
        recovery: "drop on abort",
        source: "crates/ha-runtime/src/turn_loop/finalize.rs",
    },
    RuntimeResourceRow {
        resource: "writeScope",
        owner: "Task",
        concurrency_rule: "disjoint path mutex per workspace",
        acquire_at: "drain_queue admission",
        release_at: "task exit ActiveTaskGuard drop",
        recovery: "reevaluate on terminal",
        source: "crates/ha-runtime/src/task_lifecycle/mod.rs",
    },
    RuntimeResourceRow {
        resource: "browser_session",
        owner: "BrowserArbitrator",
        concurrency_rule: "single in_flight_op_id per session",
        acquire_at: "begin_agent_op",
        release_at: "finish_agent_op / release_to_agent",
        recovery: "unlock on idle",
        source: "crates/ha-operators/src/browser_bridge_op.rs",
    },
];

pub fn lookup_runtime_config_key_policy(
    key: &str,
) -> Result<Option<&'static RuntimeConfigKeyRow>, String> {
    appsdk_table_engine::find_rule(RUNTIME_CONFIG_KEYS_TABLE, |row| row.key == key)
        .map_err(|code| format!("RUNTIME_CONFIG_KEYS_TABLE conflict for `{key}`: {code}"))
}

pub fn is_hot_reloadable_runtime_config_key(key: &str) -> bool {
    lookup_runtime_config_key_policy(key).ok().flatten().is_some_and(|row| row.hot_reload)
}

// @table:decisions module=resources object=RuntimeConfigKey
pub static RUNTIME_CONFIG_KEYS_TABLE: &[RuntimeConfigKeyRow] = &[
    RuntimeConfigKeyRow {
        key: "data_root",
        value_type: "PathBuf",
        source_priority: "override > env > ~/.humanagent",
        default_val: "~/.humanagent",
        hot_reload: false,
        sensitive: "no",
        source: "crates/ha-config/src/schema.rs",
    },
    RuntimeConfigKeyRow {
        key: "max_concurrency",
        value_type: "usize",
        source_priority: "config.toml > default(min 2)",
        default_val: "4",
        hot_reload: true,
        sensitive: "no",
        source: "crates/ha-config/src/schema.rs",
    },
    RuntimeConfigKeyRow {
        key: "context_window_tokens",
        value_type: "usize",
        source_priority: "config.toml > default",
        default_val: "262144",
        hot_reload: true,
        sensitive: "no",
        source: "crates/ha-config/src/schema.rs",
    },
    RuntimeConfigKeyRow {
        key: "compact_threshold_percent",
        value_type: "usize",
        source_priority: "config.toml > default",
        default_val: "90",
        hot_reload: true,
        sensitive: "no",
        source: "crates/ha-config/src/schema.rs",
    },
    RuntimeConfigKeyRow {
        key: "checkpoint_interval_steps",
        value_type: "usize",
        source_priority: "config.toml > default",
        default_val: "100",
        hot_reload: true,
        sensitive: "no",
        source: "crates/ha-config/src/schema.rs",
    },
    RuntimeConfigKeyRow {
        key: "compact_keep_recent_steps",
        value_type: "usize",
        source_priority: "config.toml > default",
        default_val: "20",
        hot_reload: false,
        sensitive: "no",
        source: "crates/ha-config/src/schema.rs",
    },
    RuntimeConfigKeyRow {
        key: "provider_pool",
        value_type: "BTreeMap<String, ProviderPoolEntry>",
        source_priority: "config.toml + oauth_store",
        default_val: "empty",
        hot_reload: true,
        sensitive: "api_key / oauth_token",
        source: "crates/ha-config/src/schema.rs",
    },
];

#[inline]
pub fn lookup_runtime_event(wire_name: &str) -> Option<&'static RuntimeEventRow> {
    select_runtime_event(RUNTIME_EVENTS_TABLE, wire_name)
        .expect("RUNTIME_EVENTS_TABLE must not contain ambiguous event keys")
}

fn select_runtime_event<'a>(
    rows: &'a [RuntimeEventRow],
    wire_name: &str,
) -> Result<Option<&'a RuntimeEventRow>, &'static str> {
    try_select(rows, |r| r.event == wire_name)
}

#[inline]
pub fn should_event_bump_tasks_version(wire_name: &str) -> bool {
    lookup_runtime_event(wire_name)
        .map(|r| r.bumps_tasks_version)
        .unwrap_or(false)
}

// @table:protocols object=RuntimeWindowEvent module=events
pub static RUNTIME_WINDOW_EVENTS_TABLE: &[(&str, &str)] = &[
    ("providers.updated", "ha:providers-updated"),
    ("provider.health", "ha:providers-updated"),
    ("design.updated", "ha:design-updated"),
    ("design.approved", "ha:design-updated"),
    ("daemon.update_ready", "ha:daemon-update-ready"),
];

#[inline]
pub fn lookup_runtime_window_event(wire_name: &str) -> Option<&'static str> {
    select(RUNTIME_WINDOW_EVENTS_TABLE, |(ev_name, _)| *ev_name == wire_name)
        .map(|(_, win_ev)| *win_ev)
}

/// Exports the 4-layer x 9-Subject ontology baseline plus every object's layer and Subject
/// for `GET /api/system/ui-schema`.
pub fn export_ontology_schema_json() -> Value {
    json!({
        "layers": [
            OntologyLayer::L0Base.as_str(),
            OntologyLayer::L1Ledger.as_str(),
            OntologyLayer::L2Execution.as_str(),
            OntologyLayer::L3Peripheral.as_str(),
        ],
        "subjects": ONTOLOGY_SUBJECTS_TABLE
            .iter()
            .map(|s| json!({
                "id": s.id,
                "layer": s.layer.as_str(),
                "ownerModule": s.owner_module,
                "responsibility": s.responsibility,
            }))
            .collect::<Vec<_>>(),
        "objects": ONTOLOGY_OBJECTS_TABLE
            .iter()
            .map(|o| json!({
                "object": o.object,
                "subjectId": o.subject_id,
                "layer": o.layer,
                "idField": o.id_field,
                "owner": o.owner,
                "stateful": o.stateful,
            }))
            .collect::<Vec<_>>(),
        "relations": ONTOLOGY_RELATIONS_TABLE
            .iter()
            .map(|r| json!({
                "id": r.id,
                "from": r.from,
                "relation": r.relation,
                "to": r.to,
                "cardinality": r.cardinality,
            }))
            .collect::<Vec<_>>(),
    })
}

pub fn export_runtime_events_json() -> Value {
    Value::Array(
        RUNTIME_EVENTS_TABLE
            .iter()
            .map(|r| {
                json!({
                    "event": r.event,
                    "mode": r.mode,
                    "bumpsTasksVersion": r.bumps_tasks_version,
                    "uiDeltaAction": r.ui_delta_action,
                    "uiWindowEvent": lookup_runtime_window_event(r.event),
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    #[test]
    fn ambiguous_runtime_event_match_is_rejected() {
        let row = RUNTIME_EVENTS_TABLE[0];
        let duplicate_rows = [row, row];

        assert!(matches!(
            select_runtime_event(&duplicate_rows, row.event),
            Err("TABLE_RULE_AMBIGUOUS")
        ));
        assert!(matches!(
            select_runtime_event(&[row], "__missing_event__"),
            Ok(None)
        ));
    }

    fn render_objects_markdown() -> String {
        let mut out = String::from(
            "---\n\
             module: objects\n\
             mode: generated\n\
             source_paths:\n\
             \x20 - crates/ha-config/src/ontology_table.rs\n\
             ---\n\
             # Global Objects & Authority Stores\n\n\
             ## Subjects\n\n\
             | Subject | Layer | OwnerModule | Responsibility |\n\
             | --- | --- | --- | --- |\n",
        );
        for s in ONTOLOGY_SUBJECTS_TABLE {
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                s.id,
                s.layer.as_str(),
                s.owner_module,
                s.responsibility
            ));
        }
        out.push_str(
            "\n## Objects\n\n\
             | Object | Layer | Subject | IdField | AuthorityStore | DerivedViews | Owner | Stateful |\n\
             | --- | --- | --- | --- | --- | --- | --- | --- |\n",
        );
        for r in ONTOLOGY_OBJECTS_TABLE {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
                r.object,
                r.layer,
                r.subject_id,
                r.id_field,
                r.authority_store,
                r.derived_views,
                r.owner,
                if r.stateful { "yes" } else { "no" }
            ));
        }
        out
    }

    fn render_relations_markdown() -> String {
        let mut out = String::from(
            "---\n\
             module: relations\n\
             mode: generated\n\
             source_paths:\n\
             \x20 - crates/ha-config/src/ontology_table.rs\n\
             ---\n\
             # Global Object Relations\n\n\
             ## Relations\n\n\
             | From | Relation | To | Cardinality | Direction | Cascade |\n\
             | --- | --- | --- | --- | --- | --- |\n",
        );
        for r in ONTOLOGY_RELATIONS_TABLE {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} |\n",
                r.from, r.relation, r.to, r.cardinality, r.direction, r.cascade
            ));
        }
        out
    }

    fn render_events_markdown() -> String {
        let mut out = String::from(
            "---\n\
             module: events\n\
             mode: generated\n\
             source_paths:\n\
             \x20 - crates/ha-config/src/ontology_table.rs\n\
             \x20 - crates/ha-runtime/src/projection.rs\n\
             ---\n\
             # Sync & Async Event Bus\n\n\
             ## Events\n\n\
             | Event | Mode | Producer | Consumer | TargetOp | Coalesce | OnFailure | BumpsTasksVersion | Source |\n\
             | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n",
        );
        for r in RUNTIME_EVENTS_TABLE {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                r.event,
                r.mode,
                r.producer,
                r.consumer,
                r.target_op,
                r.coalesce,
                r.on_failure,
                if r.bumps_tasks_version { "yes" } else { "no" },
                r.source
            ));
        }
        out
    }

    fn render_resources_markdown() -> String {
        let mut out = String::from(
            "---\n\
             module: resources\n\
             mode: generated\n\
             source_paths:\n\
             \x20 - crates/ha-config/src/ontology_table.rs\n\
             ---\n\
             # Resources, Concurrency & Config\n\n\
             ## Resources\n\n\
             | Resource | Owner | ConcurrencyRule | AcquireAt | ReleaseAt | Recovery | Source |\n\
             | --- | --- | --- | --- | --- | --- | --- |\n",
        );
        for r in RUNTIME_RESOURCES_TABLE {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} |\n",
                r.resource,
                r.owner,
                r.concurrency_rule,
                r.acquire_at,
                r.release_at,
                r.recovery,
                r.source
            ));
        }
        out.push_str(
            "\n## Config\n\n\
             | Key | Type | SourcePriority | Default | HotReload | Sensitive | Source |\n\
             | --- | --- | --- | --- | --- | --- | --- |\n",
        );
        for c in RUNTIME_CONFIG_KEYS_TABLE {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} |\n",
                c.key,
                c.value_type,
                c.source_priority,
                c.default_val,
                if c.hot_reload { "yes" } else { "no" },
                c.sensitive,
                c.source
            ));
        }
        out
    }

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    collect_rs_files(&p, out);
                } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
                    out.push(p);
                }
            }
        }
    }

    fn extract_called_first_str_arg<'a>(src: &'a str, fn_name: &str) -> Vec<&'a str> {
        let mut found = Vec::new();
        let needle = format!("{fn_name}(");
        let mut rest = src;
        while let Some(pos) = rest.find(&needle) {
            rest = &rest[pos + needle.len()..];
            let trimmed = rest.trim_start();
            if let Some(after_quote) = trimmed.strip_prefix('"') {
                if let Some(end_q) = after_quote.find('"') {
                    found.push(&after_quote[..end_q]);
                }
            }
        }
        found
    }

    #[test]
    fn ontology_tables_have_existing_paths_event_coverage_and_zero_markdown_drift() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf();

        let mut subject_ids = BTreeSet::new();
        for s in ONTOLOGY_SUBJECTS_TABLE {
            assert!(subject_ids.insert(s.id), "duplicate ontology subject `{}`", s.id);
            assert!(
                repo_root.join(s.owner_module).exists(),
                "ONTOLOGY_SUBJECTS_TABLE `{}` owner module missing: {}",
                s.id,
                s.owner_module
            );
        }
        assert_eq!(subject_ids.len(), 11, "ontology baseline must declare all 11 Subjects");

        let mut obj_names = BTreeSet::new();
        for r in ONTOLOGY_OBJECTS_TABLE {
            assert!(obj_names.insert(r.object), "duplicate ontology object `{}`", r.object);
            let subject = ONTOLOGY_SUBJECTS_TABLE
                .iter()
                .find(|s| s.id == r.subject_id)
                .unwrap_or_else(|| panic!("object `{}` references unknown subject `{}`", r.object, r.subject_id));
            assert_eq!(r.layer, subject.layer.as_str(), "object `{}` layer drifted from its subject", r.object);
            assert!(
                repo_root.join(r.owner).exists(),
                "ONTOLOGY_OBJECTS_TABLE `{}` owner path missing: {}",
                r.object,
                r.owner
            );
        }
        for rel in ONTOLOGY_RELATIONS_TABLE {
            assert!(obj_names.contains(rel.from), "relation from unknown object `{}`", rel.from);
            assert!(obj_names.contains(rel.to), "relation to unknown object `{}`", rel.to);
        }

        let mut ev_names = BTreeSet::new();
        for r in RUNTIME_EVENTS_TABLE {
            assert!(ev_names.insert(r.event), "duplicate runtime event `{}`", r.event);
            assert!(
                repo_root.join(r.source).exists(),
                "RUNTIME_EVENTS_TABLE `{}` source path missing: {}",
                r.event,
                r.source
            );
        }

        let mut res_names = BTreeSet::new();
        for r in RUNTIME_RESOURCES_TABLE {
            assert!(res_names.insert(r.resource), "duplicate resource `{}`", r.resource);
            assert!(repo_root.join(r.source).exists(), "resource source missing: {}", r.source);
        }

        let mut cfg_keys = BTreeSet::new();
        for c in RUNTIME_CONFIG_KEYS_TABLE {
            assert!(cfg_keys.insert(c.key), "duplicate config key `{}`", c.key);
            assert!(repo_root.join(c.source).exists(), "config source missing: {}", c.source);
            assert_eq!(is_hot_reloadable_runtime_config_key(c.key), c.hot_reload);
        }

        let mut rs_files = Vec::new();
        collect_rs_files(&repo_root.join("crates/ha-runtime/src"), &mut rs_files);
        collect_rs_files(&repo_root.join("crates/ha-server/src"), &mut rs_files);
        for file in rs_files {
            let content = std::fs::read_to_string(&file).expect("read rs file");
            for fn_name in ["broadcast_update", "gateway_broadcast"] {
                for ev_lit in extract_called_first_str_arg(&content, fn_name) {
                    assert!(
                        ev_names.contains(ev_lit),
                        "unregistered runtime event `{ev_lit}` in {} (must be declared in RUNTIME_EVENTS_TABLE)",
                        file.display()
                    );
                }
            }
        }

        let sync = std::env::var("HA_SYNC_TABLES").as_deref() == Ok("1");
        for (rel_path, expected) in [
            (".tables/objects.md", render_objects_markdown()),
            (".tables/relations.md", render_relations_markdown()),
            (".tables/events.md", render_events_markdown()),
            (".tables/resources.md", render_resources_markdown()),
        ] {
            let full = repo_root.join(rel_path);
            if sync {
                std::fs::write(&full, &expected).expect("sync .tables file");
            }
            let actual = std::fs::read_to_string(&full).expect("read .tables file");
            assert_eq!(
                actual, expected,
                "`{rel_path}` drifted from `ha_config::ontology_table` (run with HA_SYNC_TABLES=1 to sync)"
            );
        }
    }
}
