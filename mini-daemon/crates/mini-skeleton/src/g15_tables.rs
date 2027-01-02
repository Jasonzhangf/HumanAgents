//! Shared declarative lookup tables eliminating G15 multi-string branches
//! across non-`http/` modules of `mini-skeleton`.
//!
//! Every table in this module is queried exclusively via
//! `appsdk_table_engine::find_rule` (Fail-Closed on duplicate keys) and
//! dispatched via typed enum `match` at call sites.

use mini_config::{ErrorRecoveryClass, TaskEvent, TaskStatus, TicketEvent};

// ---------------------------------------------------------------------------
// 1. CLI flags, commands, and daemon subcommands (`cli.rs`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliFlag {
    DataRoot,
    Port,
    Bind,
    UiRoot,
    ProviderMode,
    PluginsDir,
    WatchDeclarative,
    AutoLoadPlugins,
    NoAutoLoadPlugins,
    ColdTasksDir,
    DryRun,
    AdvanceWatermark,
}

// @table:decisions object=CliFlagRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct CliFlagRule {
    pub flag: &'static str,
    pub kind: CliFlag,
    pub takes_value: bool,
}

pub const CLI_FLAG_TABLE: &[CliFlagRule] = &[
    CliFlagRule { flag: "--data-root", kind: CliFlag::DataRoot, takes_value: true },
    CliFlagRule { flag: "--data-dir", kind: CliFlag::DataRoot, takes_value: true },
    CliFlagRule { flag: "--port", kind: CliFlag::Port, takes_value: true },
    CliFlagRule { flag: "--bind", kind: CliFlag::Bind, takes_value: true },
    CliFlagRule { flag: "--ui-root", kind: CliFlag::UiRoot, takes_value: true },
    CliFlagRule { flag: "--provider-mode", kind: CliFlag::ProviderMode, takes_value: true },
    CliFlagRule { flag: "--plugins-dir", kind: CliFlag::PluginsDir, takes_value: true },
    CliFlagRule { flag: "--watch-declarative", kind: CliFlag::WatchDeclarative, takes_value: false },
    CliFlagRule { flag: "--auto-load-plugins", kind: CliFlag::AutoLoadPlugins, takes_value: false },
    CliFlagRule { flag: "--no-auto-load-plugins", kind: CliFlag::NoAutoLoadPlugins, takes_value: false },
    CliFlagRule { flag: "--cold-tasks-dir", kind: CliFlag::ColdTasksDir, takes_value: true },
    CliFlagRule { flag: "--dry-run", kind: CliFlag::DryRun, takes_value: false },
    CliFlagRule { flag: "--advance-watermark", kind: CliFlag::AdvanceWatermark, takes_value: false },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliCommand {
    Serve,
    Daemon,
    Acp,
    Doctor,
    Status,
    Compact,
    Workspaces,
    Send,
    History,
    Bugs,
    Reload,
    Rollback,
    Maintenance,
}

// @table:decisions object=CliCommandRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct CliCommandRule {
    pub name: &'static str,
    pub command: CliCommand,
    pub is_alias: bool,
}

pub const CLI_COMMAND_TABLE: &[CliCommandRule] = &[
    CliCommandRule { name: "serve", command: CliCommand::Serve, is_alias: false },
    CliCommandRule { name: "daemon", command: CliCommand::Daemon, is_alias: false },
    CliCommandRule { name: "acp", command: CliCommand::Acp, is_alias: false },
    CliCommandRule { name: "doctor", command: CliCommand::Doctor, is_alias: false },
    CliCommandRule { name: "status", command: CliCommand::Status, is_alias: false },
    CliCommandRule { name: "compact", command: CliCommand::Compact, is_alias: false },
    CliCommandRule { name: "projects", command: CliCommand::Workspaces, is_alias: false },
    CliCommandRule { name: "workspace", command: CliCommand::Workspaces, is_alias: true },
    CliCommandRule { name: "workspaces", command: CliCommand::Workspaces, is_alias: true },
    CliCommandRule { name: "send", command: CliCommand::Send, is_alias: false },
    CliCommandRule { name: "history", command: CliCommand::History, is_alias: false },
    CliCommandRule { name: "bug", command: CliCommand::Bugs, is_alias: false },
    CliCommandRule { name: "bugs", command: CliCommand::Bugs, is_alias: true },
    CliCommandRule { name: "reload", command: CliCommand::Reload, is_alias: false },
    CliCommandRule { name: "rollback", command: CliCommand::Rollback, is_alias: false },
    CliCommandRule { name: "maintenance", command: CliCommand::Maintenance, is_alias: false },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonSubcommand {
    Serve,
    Install,
    Uninstall,
    Status,
    Restart,
    Releases,
    Stage,
    Upgrade,
    Rollback,
    LkgPromote,
    ToggleUi,
}

// @table:decisions object=DaemonSubcommandRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct DaemonSubcommandRule {
    pub name: &'static str,
    pub subcommand: DaemonSubcommand,
    pub mutates_release_slot: bool,
}

pub const DAEMON_SUBCOMMAND_TABLE: &[DaemonSubcommandRule] = &[
    DaemonSubcommandRule { name: "serve", subcommand: DaemonSubcommand::Serve, mutates_release_slot: false },
    DaemonSubcommandRule { name: "install", subcommand: DaemonSubcommand::Install, mutates_release_slot: false },
    DaemonSubcommandRule { name: "uninstall", subcommand: DaemonSubcommand::Uninstall, mutates_release_slot: false },
    DaemonSubcommandRule { name: "status", subcommand: DaemonSubcommand::Status, mutates_release_slot: false },
    DaemonSubcommandRule { name: "restart", subcommand: DaemonSubcommand::Restart, mutates_release_slot: false },
    DaemonSubcommandRule { name: "releases", subcommand: DaemonSubcommand::Releases, mutates_release_slot: false },
    DaemonSubcommandRule { name: "stage", subcommand: DaemonSubcommand::Stage, mutates_release_slot: true },
    DaemonSubcommandRule { name: "upgrade", subcommand: DaemonSubcommand::Upgrade, mutates_release_slot: true },
    DaemonSubcommandRule { name: "rollback", subcommand: DaemonSubcommand::Rollback, mutates_release_slot: true },
    DaemonSubcommandRule { name: "lkg-promote", subcommand: DaemonSubcommand::LkgPromote, mutates_release_slot: true },
    DaemonSubcommandRule { name: "enable-ui", subcommand: DaemonSubcommand::ToggleUi, mutates_release_slot: false },
    DaemonSubcommandRule { name: "disable-ui", subcommand: DaemonSubcommand::ToggleUi, mutates_release_slot: false },
];

// ---------------------------------------------------------------------------
// 2. Ticket events (`board_ticket.rs`) and cluster ops (`cluster.rs`)
// ---------------------------------------------------------------------------

// @table:decisions object=TicketEventRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct TicketEventRule {
    pub op: &'static str,
    pub event: TicketEvent,
    pub namespaced: bool,
}

pub const TICKET_EVENT_TABLE: &[TicketEventRule] = &[
    TicketEventRule { op: "triage", event: TicketEvent::Triage, namespaced: false },
    TicketEventRule { op: "ticket.triage", event: TicketEvent::Triage, namespaced: true },
    TicketEventRule { op: "start", event: TicketEvent::Start, namespaced: false },
    TicketEventRule { op: "ticket.start", event: TicketEvent::Start, namespaced: true },
    TicketEventRule { op: "resolve", event: TicketEvent::Resolve, namespaced: false },
    TicketEventRule { op: "ticket.resolve", event: TicketEvent::Resolve, namespaced: true },
    TicketEventRule { op: "reject", event: TicketEvent::Reject, namespaced: false },
    TicketEventRule { op: "ticket.reject", event: TicketEvent::Reject, namespaced: true },
    TicketEventRule { op: "audit", event: TicketEvent::Audit, namespaced: false },
    TicketEventRule { op: "ticket.audit", event: TicketEvent::Audit, namespaced: true },
    TicketEventRule { op: "reopen", event: TicketEvent::Reopen, namespaced: false },
    TicketEventRule { op: "ticket.reopen", event: TicketEvent::Reopen, namespaced: true },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterOpKind {
    Register,
    Remove,
    SetRole,
    SetCeo,
    Poll,
}

// @table:decisions object=ClusterOpRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct ClusterOpRule {
    pub op: &'static str,
    pub kind: ClusterOpKind,
    pub persists_state: bool,
}

pub const CLUSTER_OP_TABLE: &[ClusterOpRule] = &[
    ClusterOpRule { op: "register", kind: ClusterOpKind::Register, persists_state: true },
    ClusterOpRule { op: "register_peer", kind: ClusterOpKind::Register, persists_state: true },
    ClusterOpRule { op: "upsert", kind: ClusterOpKind::Register, persists_state: true },
    ClusterOpRule { op: "upsert_peer", kind: ClusterOpKind::Register, persists_state: true },
    ClusterOpRule { op: "remove", kind: ClusterOpKind::Remove, persists_state: true },
    ClusterOpRule { op: "remove_peer", kind: ClusterOpKind::Remove, persists_state: true },
    ClusterOpRule { op: "delete", kind: ClusterOpKind::Remove, persists_state: true },
    ClusterOpRule { op: "set_role", kind: ClusterOpKind::SetRole, persists_state: true },
    ClusterOpRule { op: "set_ceo", kind: ClusterOpKind::SetCeo, persists_state: true },
    ClusterOpRule { op: "promote", kind: ClusterOpKind::SetCeo, persists_state: true },
    ClusterOpRule { op: "designate_ceo", kind: ClusterOpKind::SetCeo, persists_state: true },
    ClusterOpRule { op: "poll", kind: ClusterOpKind::Poll, persists_state: false },
    ClusterOpRule { op: "heartbeat", kind: ClusterOpKind::Poll, persists_state: false },
    ClusterOpRule { op: "probe", kind: ClusterOpKind::Poll, persists_state: false },
];

// ---------------------------------------------------------------------------
// 3. Journal event classification (`context_assembly.rs`,
//    `context_checkpoint_kv.rs`, `pause_state.rs`, `projection.rs`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalDeltaFormat {
    ToolCall,
    ToolResult,
    ModelText,
    InboundMessage,
}

// @table:decisions object=JournalDeltaRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct JournalDeltaRule {
    pub kind: &'static str,
    pub format: JournalDeltaFormat,
    pub directive_source: bool,
}

pub const JOURNAL_DELTA_FORMAT_TABLE: &[JournalDeltaRule] = &[
    JournalDeltaRule { kind: "tool.call", format: JournalDeltaFormat::ToolCall, directive_source: false },
    JournalDeltaRule { kind: "tool.result", format: JournalDeltaFormat::ToolResult, directive_source: false },
    JournalDeltaRule { kind: "model.text", format: JournalDeltaFormat::ModelText, directive_source: false },
    JournalDeltaRule { kind: "task.steered", format: JournalDeltaFormat::InboundMessage, directive_source: true },
    JournalDeltaRule { kind: "task.input", format: JournalDeltaFormat::InboundMessage, directive_source: true },
    JournalDeltaRule { kind: "task.handoff", format: JournalDeltaFormat::InboundMessage, directive_source: false },
    JournalDeltaRule { kind: "user.input", format: JournalDeltaFormat::InboundMessage, directive_source: true },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnreadInputEffect {
    MarkUnread,
    MarkRead,
}

// @table:decisions object=UnreadInputRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct UnreadInputRule {
    pub kind: &'static str,
    pub effect: UnreadInputEffect,
    pub marks_turn_settled: bool,
}

pub const UNREAD_INPUT_EVENT_TABLE: &[UnreadInputRule] = &[
    UnreadInputRule { kind: "task.input", effect: UnreadInputEffect::MarkUnread, marks_turn_settled: false },
    UnreadInputRule { kind: "task.steered", effect: UnreadInputEffect::MarkUnread, marks_turn_settled: false },
    UnreadInputRule { kind: "steer", effect: UnreadInputEffect::MarkUnread, marks_turn_settled: false },
    UnreadInputRule { kind: "turn.end", effect: UnreadInputEffect::MarkRead, marks_turn_settled: true },
    UnreadInputRule { kind: "turn.completed", effect: UnreadInputEffect::MarkRead, marks_turn_settled: true },
    UnreadInputRule { kind: "task.stopped", effect: UnreadInputEffect::MarkRead, marks_turn_settled: true },
    UnreadInputRule { kind: "task.closed", effect: UnreadInputEffect::MarkRead, marks_turn_settled: true },
    UnreadInputRule { kind: "task.waiting", effect: UnreadInputEffect::MarkRead, marks_turn_settled: false },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyJournalKind {
    Closed,
    Waiting,
    ToolResult,
    Checkpoint,
    Accepted,
    Stopped,
    ClearPauseFlags,
    Steered,
    Handoff,
    Snapshot,
    GoalUpdated,
}

// @table:decisions object=LegacyJournalKindRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct LegacyJournalKindRule {
    pub kind: &'static str,
    pub action: LegacyJournalKind,
    pub clears_pending_prompts: bool,
}

pub const LEGACY_JOURNAL_KIND_TABLE: &[LegacyJournalKindRule] = &[
    LegacyJournalKindRule { kind: "task.closed", action: LegacyJournalKind::Closed, clears_pending_prompts: true },
    LegacyJournalKindRule { kind: "task.waiting", action: LegacyJournalKind::Waiting, clears_pending_prompts: false },
    LegacyJournalKindRule { kind: "tool.result", action: LegacyJournalKind::ToolResult, clears_pending_prompts: false },
    LegacyJournalKindRule { kind: "checkpoint", action: LegacyJournalKind::Checkpoint, clears_pending_prompts: false },
    LegacyJournalKindRule { kind: "task.accepted", action: LegacyJournalKind::Accepted, clears_pending_prompts: true },
    LegacyJournalKindRule { kind: "task.stopped", action: LegacyJournalKind::Stopped, clears_pending_prompts: true },
    LegacyJournalKindRule { kind: "task.queued", action: LegacyJournalKind::ClearPauseFlags, clears_pending_prompts: true },
    LegacyJournalKindRule { kind: "task.reopened", action: LegacyJournalKind::ClearPauseFlags, clears_pending_prompts: true },
    LegacyJournalKindRule { kind: "task.started", action: LegacyJournalKind::ClearPauseFlags, clears_pending_prompts: true },
    LegacyJournalKindRule { kind: "task.steered", action: LegacyJournalKind::Steered, clears_pending_prompts: false },
    LegacyJournalKindRule { kind: "task.steer", action: LegacyJournalKind::Steered, clears_pending_prompts: false },
    LegacyJournalKindRule { kind: "task.handoff", action: LegacyJournalKind::Handoff, clears_pending_prompts: false },
    LegacyJournalKindRule { kind: "task.snapshot", action: LegacyJournalKind::Snapshot, clears_pending_prompts: false },
    LegacyJournalKindRule { kind: "task.goal_updated", action: LegacyJournalKind::GoalUpdated, clears_pending_prompts: false },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostFoldJournalKind {
    Archived,
    Unarchived,
    Blocked,
}

// @table:decisions object=PostFoldJournalRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct PostFoldJournalRule {
    pub kind: &'static str,
    pub action: PostFoldJournalKind,
    pub closes_stage: bool,
}

pub const POST_FOLD_JOURNAL_KIND_TABLE: &[PostFoldJournalRule] = &[
    PostFoldJournalRule { kind: "task.archived", action: PostFoldJournalKind::Archived, closes_stage: true },
    PostFoldJournalRule { kind: "task.unarchived", action: PostFoldJournalKind::Unarchived, closes_stage: false },
    PostFoldJournalRule { kind: "task.blocked", action: PostFoldJournalKind::Blocked, closes_stage: false },
];

// @table:decisions object=ErrorRecoveryClassRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct ErrorRecoveryClassRule {
    pub wire: &'static str,
    pub class: ErrorRecoveryClass,
    pub default_retryable: bool,
}

pub const ERROR_RECOVERY_CLASS_TABLE: &[ErrorRecoveryClassRule] = &[
    ErrorRecoveryClassRule { wire: "terminal_logic", class: ErrorRecoveryClass::TerminalLogic, default_retryable: false },
    ErrorRecoveryClassRule { wire: "requires_user_decision", class: ErrorRecoveryClass::RequiresUserDecision, default_retryable: false },
    ErrorRecoveryClassRule { wire: "recoverable_with_provider_switch", class: ErrorRecoveryClass::RecoverableWithProviderSwitch, default_retryable: true },
    ErrorRecoveryClassRule { wire: "recoverable_infra", class: ErrorRecoveryClass::RecoverableInfra, default_retryable: true },
];

pub const SNAPSHOT_RESERVED_KEYS: &[&str] = &[
    "title",
    "directive",
    "projectId",
    "parentTaskId",
    "currentOwner",
    "creatorId",
    "holder",
    "ownerEpoch",
    "turnCount",
    "bugIds",
    "status",
    "stage",
    "pendingAsk",
    "pendingApproval",
    "lastError",
];

pub const TURN_COUNT_FLOOR_EVENTS: &[&str] = &["turn.started", "model.text"];

pub const REASONING_DELTA_EVENT_TYPES: &[&str] = &["reasoning.delta", "reasoning_delta"];

// ---------------------------------------------------------------------------
// 4. Role, Gate 1, and Sub-role wire mapping (`pause_state.rs`,
//    `turn_loop.rs`, `plugin_host/upgrade.rs`, `projection_ui.rs`)
// ---------------------------------------------------------------------------

/// External top-level interactive roles (shared by `pause_state` and `turn_loop`).
pub const TOP_LEVEL_EXTERNAL_ROLES: &[&str] = &["explicit", "ceo"];

// @table:decisions object=Gate1ActorPatternRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct Gate1ActorPatternRule {
    pub pattern: &'static str,
    pub is_suffix: bool,
    pub canonical: &'static str,
}

pub const GATE1_TECH_MASTER_PATTERNS: &[Gate1ActorPatternRule] = &[
    Gate1ActorPatternRule { pattern: "tech_master", is_suffix: false, canonical: "tech_master" },
    Gate1ActorPatternRule { pattern: "techmaster", is_suffix: false, canonical: "tech_master" },
    Gate1ActorPatternRule { pattern: ":tech_master", is_suffix: true, canonical: "tech_master" },
];

// @table:decisions object=SubagentRoleWireRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct SubagentRoleWireRule {
    pub raw: &'static str,
    pub canonical: &'static str,
    pub is_alias: bool,
}

pub const SUBAGENT_ROLE_WIRE_TABLE: &[SubagentRoleWireRule] = &[
    SubagentRoleWireRule { raw: "worker", canonical: "worker", is_alias: false },
    SubagentRoleWireRule { raw: "planner", canonical: "worker", is_alias: true },
    SubagentRoleWireRule { raw: "reviewer", canonical: "reviewer", is_alias: false },
    SubagentRoleWireRule { raw: "verifier", canonical: "reviewer", is_alias: true },
    SubagentRoleWireRule { raw: "auditor", canonical: "auditor", is_alias: false },
    SubagentRoleWireRule { raw: "tech_master", canonical: "tech_master", is_alias: false },
    SubagentRoleWireRule { raw: "techmaster", canonical: "tech_master", is_alias: true },
];

// @table:decisions object=RuntimeRoleWireRule module=g15_tables
pub const RUNTIME_ROLE_WIRE_TABLE: &[SubagentRoleWireRule] = &[
    SubagentRoleWireRule { raw: "ceo", canonical: "ceo", is_alias: false },
    SubagentRoleWireRule { raw: "explicit", canonical: "explicit", is_alias: false },
    SubagentRoleWireRule { raw: "implicit", canonical: "implicit", is_alias: false },
    SubagentRoleWireRule { raw: "memory", canonical: "memory", is_alias: false },
    SubagentRoleWireRule { raw: "patrol", canonical: "patrol", is_alias: false },
];

pub const SHORT_WORKER_ROLE_PREFIXES: &[&str] = &["w"];

/// Normalize any raw role or agent suffix (including numbered suffixes like `reviewer-1`,
/// `verifier-2`, `worker-3`, `w1`, `planner`, `techmaster`) via declarative tables.
/// Unknown or unrecognized roles fail closed to least-privilege readonly `"reviewer"`.
pub fn normalize_runtime_role(raw: &str) -> &'static str {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return "reviewer";
    }
    let base = match lower.rsplit_once('-') {
        Some((prefix, suffix))
            if !prefix.is_empty()
                && !suffix.is_empty()
                && suffix.bytes().all(|b| b.is_ascii_digit()) =>
        {
            prefix
        }
        _ => lower.as_str(),
    };
    if let Ok(Some(rule)) =
        appsdk_table_engine::find_rule(RUNTIME_ROLE_WIRE_TABLE, |r| r.raw == base)
    {
        return rule.canonical;
    }
    if let Ok(Some(rule)) =
        appsdk_table_engine::find_rule(SUBAGENT_ROLE_WIRE_TABLE, |r| r.raw == base)
    {
        return rule.canonical;
    }
    let is_short_worker = appsdk_table_engine::find_rule(SHORT_WORKER_ROLE_PREFIXES, |p| {
        base.strip_prefix(*p)
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    })
    .ok()
    .flatten()
    .is_some();
    if is_short_worker {
        return "worker";
    }
    "reviewer"
}

/// Mutating tool primitives requiring pre-flight `"in_flight"` WAL idempotency records.
pub const MUTATING_IDEMPOTENT_TOOLS: &[&str] = &[
    "swarm.spawn",
    "exec_command",
    "write_file",
    "edit_file",
    "exec.op",
    "schedule.op",
    "ledger.op",
    "task.op",
    "swarm.send",
    "swarm.stop",
    "fs.op",
];

// ---------------------------------------------------------------------------
// 5. Reasoning DAG, WASM ABI exports, and provider routing
//    (`dag_executor.rs`, `plugin_host/wasm_host.rs`, `turn_telemetry.rs`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningDagOp {
    AdmitTurnBudget,
    AssemblePrefixTail,
    InvokeBackendPlugin,
    AdjudicateToolMask,
    ExecuteIdempotentTools,
    SettleTurnCheckpoint,
}

// @table:decisions object=ReasoningDagOpRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct ReasoningDagOpRule {
    pub operator: &'static str,
    pub kind: ReasoningDagOp,
    pub side_effecting: bool,
}

pub const REASONING_DAG_OP_TABLE: &[ReasoningDagOpRule] = &[
    ReasoningDagOpRule { operator: "mini.reasoning.admit_turn_budget", kind: ReasoningDagOp::AdmitTurnBudget, side_effecting: false },
    ReasoningDagOpRule { operator: "mini.reasoning.assemble_prefix_tail", kind: ReasoningDagOp::AssemblePrefixTail, side_effecting: false },
    ReasoningDagOpRule { operator: "mini.reasoning.invoke_backend_plugin", kind: ReasoningDagOp::InvokeBackendPlugin, side_effecting: true },
    ReasoningDagOpRule { operator: "mini.reasoning.adjudicate_tool_mask", kind: ReasoningDagOp::AdjudicateToolMask, side_effecting: false },
    ReasoningDagOpRule { operator: "mini.reasoning.execute_idempotent_tools", kind: ReasoningDagOp::ExecuteIdempotentTools, side_effecting: true },
    ReasoningDagOpRule { operator: "mini.reasoning.settle_turn_checkpoint", kind: ReasoningDagOp::SettleTurnCheckpoint, side_effecting: false },
];

pub const WASM_EXP_MEMORY: u8 = 1 << 0;
pub const WASM_EXP_CHIP_ABI: u8 = 1 << 1;
pub const WASM_EXP_CHIP_EVAL: u8 = 1 << 2;
pub const WASM_EXP_CHIP_ALLOC: u8 = 1 << 3;
pub const WASM_EXP_HA_ALLOC: u8 = 1 << 4;
pub const WASM_EXP_HA_EVAL: u8 = 1 << 5;

// @table:decisions object=WasmExportFlagRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct WasmExportFlagRule {
    pub export_name: &'static str,
    pub bit: u8,
    pub required_for_chip_v1: bool,
}

pub const WASM_EXPORT_FLAG_TABLE: &[WasmExportFlagRule] = &[
    WasmExportFlagRule { export_name: "memory", bit: WASM_EXP_MEMORY, required_for_chip_v1: true },
    WasmExportFlagRule { export_name: "chip_abi_version", bit: WASM_EXP_CHIP_ABI, required_for_chip_v1: true },
    WasmExportFlagRule { export_name: "chip_eval", bit: WASM_EXP_CHIP_EVAL, required_for_chip_v1: true },
    WasmExportFlagRule { export_name: "chip_alloc", bit: WASM_EXP_CHIP_ALLOC, required_for_chip_v1: true },
    WasmExportFlagRule { export_name: "ha_alloc", bit: WASM_EXP_HA_ALLOC, required_for_chip_v1: false },
    WasmExportFlagRule { export_name: "ha_eval", bit: WASM_EXP_HA_EVAL, required_for_chip_v1: false },
];

/// Provider pool `kind` values routed through the HTTP LLM provider chain.
pub const HTTP_PROVIDER_KINDS: &[&str] = &["http", "openai", "anthropic", ""];

// ---------------------------------------------------------------------------
// 6. Task ops, blocked-candidate statuses, and tool dispatch
//    (`tool_hooks_runtime.rs`, `tool_routing.rs`, `tool_schemas.rs`,
//     `tools.rs`, `tools_exec_fs.rs`, `turn_settlement.rs`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskSubOpClass {
    HumanApproval,
    ResumeLike,
    Stop,
    Archive,
    Unarchive,
    SwitchModel,
    UpdateGoal,
}

// @table:decisions object=TaskSubOpClassRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct TaskSubOpClassRule {
    pub sub_op: &'static str,
    pub class: TaskSubOpClass,
    pub clears_pause_entries: bool,
}

pub const TASK_SUB_OP_CLASS_TABLE: &[TaskSubOpClassRule] = &[
    TaskSubOpClassRule { sub_op: "approve", class: TaskSubOpClass::HumanApproval, clears_pause_entries: false },
    TaskSubOpClassRule { sub_op: "reject", class: TaskSubOpClass::HumanApproval, clears_pause_entries: false },
    TaskSubOpClassRule { sub_op: "answer", class: TaskSubOpClass::HumanApproval, clears_pause_entries: false },
    TaskSubOpClassRule { sub_op: "resolve_approval", class: TaskSubOpClass::HumanApproval, clears_pause_entries: false },
    TaskSubOpClassRule { sub_op: "resume", class: TaskSubOpClass::ResumeLike, clears_pause_entries: true },
    TaskSubOpClassRule { sub_op: "reopen", class: TaskSubOpClass::ResumeLike, clears_pause_entries: true },
    TaskSubOpClassRule { sub_op: "enqueue", class: TaskSubOpClass::ResumeLike, clears_pause_entries: true },
    TaskSubOpClassRule { sub_op: "start", class: TaskSubOpClass::ResumeLike, clears_pause_entries: true },
    TaskSubOpClassRule { sub_op: "dispatch", class: TaskSubOpClass::ResumeLike, clears_pause_entries: true },
    TaskSubOpClassRule { sub_op: "stop", class: TaskSubOpClass::Stop, clears_pause_entries: false },
    TaskSubOpClassRule { sub_op: "archive", class: TaskSubOpClass::Archive, clears_pause_entries: false },
    TaskSubOpClassRule { sub_op: "unarchive", class: TaskSubOpClass::Unarchive, clears_pause_entries: false },
    TaskSubOpClassRule { sub_op: "switch_model", class: TaskSubOpClass::SwitchModel, clears_pause_entries: false },
    TaskSubOpClassRule { sub_op: "update_goal", class: TaskSubOpClass::UpdateGoal, clears_pause_entries: false },
    TaskSubOpClassRule { sub_op: "set_goal", class: TaskSubOpClass::UpdateGoal, clears_pause_entries: false },
    TaskSubOpClassRule { sub_op: "rename", class: TaskSubOpClass::UpdateGoal, clears_pause_entries: false },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitingReasonKind {
    ExplicitHandoff,
    IdleDependency,
}

// @table:decisions object=WaitingReasonRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct WaitingReasonRule {
    pub reason: &'static str,
    pub kind: WaitingReasonKind,
}

pub const WAITING_REASON_POLICY_TABLE: &[WaitingReasonRule] = &[
    WaitingReasonRule { reason: "handed_off", kind: WaitingReasonKind::ExplicitHandoff },
    WaitingReasonRule { reason: "waiting_external", kind: WaitingReasonKind::ExplicitHandoff },
    WaitingReasonRule { reason: "waiting_review", kind: WaitingReasonKind::ExplicitHandoff },
    WaitingReasonRule { reason: "waiting_peer", kind: WaitingReasonKind::ExplicitHandoff },
    WaitingReasonRule { reason: "waiting_children", kind: WaitingReasonKind::IdleDependency },
    WaitingReasonRule { reason: "waiting_timer", kind: WaitingReasonKind::IdleDependency },
    WaitingReasonRule { reason: "waiting_managed_exec", kind: WaitingReasonKind::IdleDependency },
];

pub fn classify_waiting_reason(raw: &str) -> Option<WaitingReasonKind> {
    appsdk_table_engine::find_rule(WAITING_REASON_POLICY_TABLE, |r| {
        r.reason.eq_ignore_ascii_case(raw.trim())
    })
    .ok()
    .flatten()
    .map(|r| r.kind)
}

pub const HARD_REJECT_DECISIONS: &[&str] = &["reject", "deny", "stop", "cancel"];

pub const WORKTREE_CLEANUP_OPS: &[&str] = &["close", "stop", "archive"];

pub const PARENT_CLOSING_TASK_OPS: &[&str] = &[
    "close",
    "complete",
    "succeed",
    "archive",
    "fail",
    "block",
];

pub const READONLY_TASK_OPS: &[&str] = &["inspect_stall", "status"];

pub const LEADER_ROLE_SUFFIXES: &[&str] = &[":explicit", ":implicit"];

pub fn is_parent_closing_task_op(op: &str) -> bool {
    appsdk_table_engine::find_rule(PARENT_CLOSING_TASK_OPS, |k| *k == op)
        .ok()
        .flatten()
        .is_some()
}

pub fn is_readonly_task_op(op: &str) -> bool {
    appsdk_table_engine::find_rule(READONLY_TASK_OPS, |k| *k == op)
        .ok()
        .flatten()
        .is_some()
}

pub fn is_leader_agent_key(agent_key: &str) -> bool {
    agent_key == "global:ceo"
        || appsdk_table_engine::find_rule(LEADER_ROLE_SUFFIXES, |suf| agent_key.ends_with(suf))
            .ok()
            .flatten()
            .is_some()
}

// @table:decisions object=TaskStatusHintRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct TaskStatusHintRule {
    pub op: &'static str,
    pub status: TaskStatus,
    pub event: TaskEvent,
    pub queues_for_pump: bool,
}

pub const TASK_STATUS_HINT_TABLE: &[TaskStatusHintRule] = &[
    TaskStatusHintRule { op: "enqueue", status: TaskStatus::Queued, event: TaskEvent::Enqueue, queues_for_pump: true },
    TaskStatusHintRule { op: "reopen", status: TaskStatus::Queued, event: TaskEvent::Reopen, queues_for_pump: true },
    TaskStatusHintRule { op: "resume", status: TaskStatus::Queued, event: TaskEvent::Resume, queues_for_pump: true },
    TaskStatusHintRule { op: "dispatch", status: TaskStatus::Queued, event: TaskEvent::Resume, queues_for_pump: true },
    TaskStatusHintRule { op: "start", status: TaskStatus::Queued, event: TaskEvent::Resume, queues_for_pump: true },
    TaskStatusHintRule { op: "wait", status: TaskStatus::Waiting, event: TaskEvent::YieldWait, queues_for_pump: false },
    TaskStatusHintRule { op: "yield", status: TaskStatus::Waiting, event: TaskEvent::YieldWait, queues_for_pump: false },
    TaskStatusHintRule { op: "block", status: TaskStatus::Blocked, event: TaskEvent::EscalateBlock, queues_for_pump: false },
    TaskStatusHintRule { op: "review", status: TaskStatus::ReadyForReview, event: TaskEvent::SubmitReview, queues_for_pump: false },
    TaskStatusHintRule { op: "complete", status: TaskStatus::Succeeded, event: TaskEvent::Complete, queues_for_pump: false },
    TaskStatusHintRule { op: "succeed", status: TaskStatus::Succeeded, event: TaskEvent::Complete, queues_for_pump: false },
    TaskStatusHintRule { op: "close", status: TaskStatus::Succeeded, event: TaskEvent::Complete, queues_for_pump: false },
    TaskStatusHintRule { op: "stop", status: TaskStatus::Stopped, event: TaskEvent::Stop, queues_for_pump: false },
    TaskStatusHintRule { op: "fail", status: TaskStatus::Failed, event: TaskEvent::Fail, queues_for_pump: false },
];

/// Map a task `sub_op` string to its canonical `TaskEvent` via `TASK_STATUS_HINT_TABLE`.
pub fn parse_task_op_event(op: &str) -> Option<TaskEvent> {
    appsdk_table_engine::find_rule(TASK_STATUS_HINT_TABLE, |r| r.op == op)
        .ok()
        .flatten()
        .map(|r| r.event)
}

// @table:decisions object=BlockedCandidateStatusRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct BlockedCandidateStatusRule {
    pub pattern: &'static str,
    pub is_prefix: bool,
    pub escalates_to_leader: bool,
}

pub const BLOCKED_CANDIDATE_STATUS_TABLE: &[BlockedCandidateStatusRule] = &[
    BlockedCandidateStatusRule { pattern: "blocked", is_prefix: true, escalates_to_leader: true },
    BlockedCandidateStatusRule { pattern: "needs_human", is_prefix: false, escalates_to_leader: true },
    BlockedCandidateStatusRule { pattern: "paused", is_prefix: false, escalates_to_leader: true },
    BlockedCandidateStatusRule { pattern: "failed", is_prefix: false, escalates_to_leader: true },
    BlockedCandidateStatusRule { pattern: "error", is_prefix: false, escalates_to_leader: true },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolPrimitiveKind {
    ReadFile,
    ReadImage,
    WriteFile,
    EditFile,
    FsOp,
    ExecCommand,
    ExecOp,
    ScheduleOp,
    ToolCall,
    AskUser,
    UserReply,
    UserPresent,
    TurnEnd,
    SwarmSpawn,
    SwarmSend,
    SwarmStop,
    SwarmOp,
    TaskOp,
    CheckpointOp,
    LedgerOp,
    CodeOp,
}

// @table:decisions object=ToolPrimitiveRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct ToolPrimitiveRule {
    pub name: &'static str,
    pub kind: ToolPrimitiveKind,
    pub description_override: Option<&'static str>,
}

/// Unified table of all 21 `tool-schema-v2` primitives shared by `tool_schemas` and `tools`.
pub const TOOL_PRIMITIVE_TABLE: &[ToolPrimitiveRule] = &[
    ToolPrimitiveRule { name: "read_file", kind: ToolPrimitiveKind::ReadFile, description_override: Some("Read exact file contents or line range (startLine/endLine). Prefer over shell cat/head/tail/sed.") },
    ToolPrimitiveRule { name: "read_image", kind: ToolPrimitiveKind::ReadImage, description_override: None },
    ToolPrimitiveRule { name: "write_file", kind: ToolPrimitiveKind::WriteFile, description_override: None },
    ToolPrimitiveRule { name: "edit_file", kind: ToolPrimitiveKind::EditFile, description_override: None },
    ToolPrimitiveRule { name: "fs.op", kind: ToolPrimitiveKind::FsOp, description_override: None },
    ToolPrimitiveRule { name: "exec_command", kind: ToolPrimitiveKind::ExecCommand, description_override: Some("Run shell commands (git, builds, tests, scripts) not covered by code.op or read_file. Avoid using cat/sed/grep/rg here when code.op/read_file apply.") },
    ToolPrimitiveRule { name: "exec.op", kind: ToolPrimitiveKind::ExecOp, description_override: None },
    ToolPrimitiveRule { name: "schedule.op", kind: ToolPrimitiveKind::ScheduleOp, description_override: None },
    ToolPrimitiveRule { name: "tool.call", kind: ToolPrimitiveKind::ToolCall, description_override: None },
    ToolPrimitiveRule { name: "ask.user", kind: ToolPrimitiveKind::AskUser, description_override: None },
    ToolPrimitiveRule { name: "user.reply", kind: ToolPrimitiveKind::UserReply, description_override: None },
    ToolPrimitiveRule { name: "user.present", kind: ToolPrimitiveKind::UserPresent, description_override: None },
    ToolPrimitiveRule { name: "turn.end", kind: ToolPrimitiveKind::TurnEnd, description_override: None },
    ToolPrimitiveRule { name: "swarm.spawn", kind: ToolPrimitiveKind::SwarmSpawn, description_override: None },
    ToolPrimitiveRule { name: "swarm.send", kind: ToolPrimitiveKind::SwarmSend, description_override: None },
    ToolPrimitiveRule { name: "swarm.stop", kind: ToolPrimitiveKind::SwarmStop, description_override: None },
    ToolPrimitiveRule { name: "swarm.op", kind: ToolPrimitiveKind::SwarmOp, description_override: None },
    ToolPrimitiveRule { name: "task.op", kind: ToolPrimitiveKind::TaskOp, description_override: None },
    ToolPrimitiveRule { name: "checkpoint.op", kind: ToolPrimitiveKind::CheckpointOp, description_override: Some("Save or inspect durable stage checkpoints. Calling op=\"save\" with summary/purpose/process/result/keyFacts/artifacts persists the milestone AND folds completed stage history out of live context (foldContext defaults to true) so past debt is not carried into the next stage without losing memory.") },
    ToolPrimitiveRule { name: "ledger.op", kind: ToolPrimitiveKind::LedgerOp, description_override: None },
    ToolPrimitiveRule { name: "code.op", kind: ToolPrimitiveKind::CodeOp, description_override: Some("PRIMARY code intelligence tool backed by nn-code (prefer over shell grep/rg/sed/cat): search, symbols, discover-verify, calls, value-flow, unused, ast, check, files, slice, diff-impact.") },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NnCodeSubcmdKind {
    Search,
    Symbols,
    SymbolOnly,
    SymbolGraph,
    Ast,
    Check,
    Files,
    Slice,
    DiffImpact,
}

// @table:decisions object=NnCodeSubcmdRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct NnCodeSubcmdRule {
    pub subcmd: &'static str,
    pub kind: NnCodeSubcmdKind,
    pub requires_symbol: bool,
}

pub const NN_CODE_SUBCMD_TABLE: &[NnCodeSubcmdRule] = &[
    NnCodeSubcmdRule { subcmd: "search", kind: NnCodeSubcmdKind::Search, requires_symbol: false },
    NnCodeSubcmdRule { subcmd: "symbols", kind: NnCodeSubcmdKind::Symbols, requires_symbol: false },
    NnCodeSubcmdRule { subcmd: "discover-verify", kind: NnCodeSubcmdKind::SymbolOnly, requires_symbol: true },
    NnCodeSubcmdRule { subcmd: "unused", kind: NnCodeSubcmdKind::SymbolOnly, requires_symbol: true },
    NnCodeSubcmdRule { subcmd: "calls", kind: NnCodeSubcmdKind::SymbolGraph, requires_symbol: true },
    NnCodeSubcmdRule { subcmd: "value-flow", kind: NnCodeSubcmdKind::SymbolGraph, requires_symbol: true },
    NnCodeSubcmdRule { subcmd: "ast", kind: NnCodeSubcmdKind::Ast, requires_symbol: false },
    NnCodeSubcmdRule { subcmd: "check", kind: NnCodeSubcmdKind::Check, requires_symbol: false },
    NnCodeSubcmdRule { subcmd: "files", kind: NnCodeSubcmdKind::Files, requires_symbol: false },
    NnCodeSubcmdRule { subcmd: "slice", kind: NnCodeSubcmdKind::Slice, requires_symbol: false },
    NnCodeSubcmdRule { subcmd: "diff-impact", kind: NnCodeSubcmdKind::DiffImpact, requires_symbol: false },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmOpKind {
    QueryChildren,
    Wait,
}

// @table:decisions object=SwarmOpRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct SwarmOpRule {
    pub op: &'static str,
    pub kind: SwarmOpKind,
    pub waits: bool,
}

pub const SWARM_OP_TABLE: &[SwarmOpRule] = &[
    SwarmOpRule { op: "list", kind: SwarmOpKind::QueryChildren, waits: false },
    SwarmOpRule { op: "status", kind: SwarmOpKind::QueryChildren, waits: false },
    SwarmOpRule { op: "children", kind: SwarmOpKind::QueryChildren, waits: false },
    SwarmOpRule { op: "wait", kind: SwarmOpKind::Wait, waits: true },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointOpKind {
    List,
    Save,
}

// @table:decisions object=CheckpointOpRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct CheckpointOpRule {
    pub op: &'static str,
    pub kind: CheckpointOpKind,
    pub mutates_store: bool,
}

pub const CHECKPOINT_OP_TABLE: &[CheckpointOpRule] = &[
    CheckpointOpRule { op: "list", kind: CheckpointOpKind::List, mutates_store: false },
    CheckpointOpRule { op: "load", kind: CheckpointOpKind::List, mutates_store: false },
    CheckpointOpRule { op: "save", kind: CheckpointOpKind::Save, mutates_store: true },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsOpKind {
    List,
    Stat,
    Mkdir,
    Search,
}

// @table:decisions object=FsOpRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct FsOpRule {
    pub op: &'static str,
    pub kind: FsOpKind,
    pub writes_disk: bool,
}

pub const FS_OP_TABLE: &[FsOpRule] = &[
    FsOpRule { op: "list", kind: FsOpKind::List, writes_disk: false },
    FsOpRule { op: "stat", kind: FsOpKind::Stat, writes_disk: false },
    FsOpRule { op: "mkdir", kind: FsOpKind::Mkdir, writes_disk: true },
    FsOpRule { op: "search", kind: FsOpKind::Search, writes_disk: false },
];

pub const SEARCH_IGNORED_DIRS: &[&str] = &["target", ".git", "node_modules"];

// ---------------------------------------------------------------------------
// 7. MIME lookup (`util.rs`) and ZTerm relay frames (`zterm_relay.rs`)
// ---------------------------------------------------------------------------

// @table:decisions object=MimeExtensionRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct MimeExtensionRule {
    pub ext: &'static str,
    pub mime: &'static str,
    pub is_text: bool,
}

pub const MIME_EXTENSION_TABLE: &[MimeExtensionRule] = &[
    MimeExtensionRule { ext: "html", mime: "text/html; charset=utf-8", is_text: true },
    MimeExtensionRule { ext: "js", mime: "application/javascript; charset=utf-8", is_text: true },
    MimeExtensionRule { ext: "mjs", mime: "application/javascript; charset=utf-8", is_text: true },
    MimeExtensionRule { ext: "css", mime: "text/css; charset=utf-8", is_text: true },
    MimeExtensionRule { ext: "json", mime: "application/json; charset=utf-8", is_text: true },
    MimeExtensionRule { ext: "wasm", mime: "application/wasm", is_text: false },
    MimeExtensionRule { ext: "svg", mime: "image/svg+xml", is_text: true },
    MimeExtensionRule { ext: "png", mime: "image/png", is_text: false },
    MimeExtensionRule { ext: "jpg", mime: "image/jpeg", is_text: false },
    MimeExtensionRule { ext: "jpeg", mime: "image/jpeg", is_text: false },
    MimeExtensionRule { ext: "webp", mime: "image/webp", is_text: false },
    MimeExtensionRule { ext: "gif", mime: "image/gif", is_text: false },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayFrameKind {
    RelayReady,
    RelayPeerClose,
    RelaySignal,
}

// @table:decisions object=RelayFrameRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct RelayFrameRule {
    pub frame_type: &'static str,
    pub kind: RelayFrameKind,
    pub requires_peer_id: bool,
}

pub const RELAY_FRAME_TYPE_TABLE: &[RelayFrameRule] = &[
    RelayFrameRule { frame_type: "relay-ready", kind: RelayFrameKind::RelayReady, requires_peer_id: false },
    RelayFrameRule { frame_type: "relay-peer-close", kind: RelayFrameKind::RelayPeerClose, requires_peer_id: true },
    RelayFrameRule { frame_type: "relay-signal", kind: RelayFrameKind::RelaySignal, requires_peer_id: true },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayPeerSignalKind {
    HaPing,
    HaHttpReq,
    HaSseSub,
}

// @table:decisions object=RelayPeerSignalRule module=g15_tables
#[derive(Debug, Clone, Copy)]
pub struct RelayPeerSignalRule {
    pub msg_type: &'static str,
    pub kind: RelayPeerSignalKind,
    pub spawns_task: bool,
}

pub const RELAY_PEER_SIGNAL_TABLE: &[RelayPeerSignalRule] = &[
    RelayPeerSignalRule { msg_type: "ha-ping", kind: RelayPeerSignalKind::HaPing, spawns_task: false },
    RelayPeerSignalRule { msg_type: "ha-http-req", kind: RelayPeerSignalKind::HaHttpReq, spawns_task: true },
    RelayPeerSignalRule { msg_type: "ha-sse-sub", kind: RelayPeerSignalKind::HaSseSub, spawns_task: true },
];
