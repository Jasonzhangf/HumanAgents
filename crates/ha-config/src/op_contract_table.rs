//! Single-source declarative operation contract table (`OPERATION_CONTRACT_TABLE`).
//!
//! Unifies in one pure-data table (zero external crate dependencies so `build.rs` compiles it):
//! 1. Canonical Swarm & workspace tool names, legacy compatibility `aliases`, `expose_to_model`,
//!    descriptions, and compact parameter schemas (`ParamSpec`)
//! 2. Role, subagent, and design-profile allowlist bitmasks (`RoleSurfaceMask`)
//! 3. Execution backend (`WorkspaceToolOp` vs `KernelRuntime`) & batching purity (`OpExecClass`)
//! 4. Turn-loop termination semantics (`TurnExitMode`) & active-CEO-node gating
//! 5. Role x Channel permission matrix metadata (`PermissionMeta`)


#[inline]
fn select<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> Option<&R> {
    appsdk_table_engine::find_rule(rows, accepts).expect("AppSDK Table Engine conflict in unique select")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleSurfaceMask(pub u16);

impl RoleSurfaceMask {
    pub const NONE: Self = Self(0);
    pub const CEO: Self = Self(1 << 0);
    pub const EXPLICIT: Self = Self(1 << 1);
    pub const PATROL: Self = Self(1 << 2);
    pub const IMPLICIT: Self = Self(1 << 3);
    pub const MEMORY: Self = Self(1 << 4);
    pub const AUDITOR: Self = Self(1 << 5);
    pub const SUB_REVIEWER: Self = Self(1 << 7);
    pub const SUB_AUDITOR: Self = Self(1 << 8);
    pub const SUB_WORKER: Self = Self(1 << 9);
    pub const DESIGN_AUTHOR: Self = Self(1 << 10);
    pub const DESIGN_READONLY: Self = Self(1 << 11);

    pub const MGR: Self = Self(Self::CEO.0 | Self::EXPLICIT.0);
    pub const MGR_PATROL: Self = Self(Self::MGR.0 | Self::PATROL.0);
    pub const ORCH: Self = Self(Self::MGR_PATROL.0 | Self::IMPLICIT.0);
    pub const EXEC_WRITERS: Self = Self(Self::ORCH.0 | Self::SUB_WORKER.0);
    pub const WORKSPACE_WRITERS: Self = Self(
        Self::EXPLICIT.0
            | Self::PATROL.0
            | Self::IMPLICIT.0
            | Self::SUB_WORKER.0
            | Self::DESIGN_AUTHOR.0,
    );
    pub const EDGE_EXEC: Self =
        Self(Self::EXPLICIT.0 | Self::PATROL.0 | Self::IMPLICIT.0 | Self::SUB_WORKER.0);
    pub const CONSOLE_ALL: Self = Self(
        Self::CEO.0
            | Self::EXPLICIT.0
            | Self::PATROL.0
            | Self::IMPLICIT.0
            | Self::MEMORY.0
            | Self::AUDITOR.0,
    );
    pub const ALL_NON_DESIGN: Self = Self(
        Self::CONSOLE_ALL.0
            | Self::SUB_REVIEWER.0
            | Self::SUB_AUDITOR.0
            | Self::SUB_WORKER.0,
    );
    pub const DESIGN_BOTH: Self = Self(Self::DESIGN_AUTHOR.0 | Self::DESIGN_READONLY.0);
    pub const ALL: Self = Self(Self::ALL_NON_DESIGN.0 | Self::DESIGN_BOTH.0);

    pub const fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
    pub const fn contains(self, bit: Self) -> bool {
        (self.0 & bit.0) == bit.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpBackend {
    WorkspaceToolOp,
    KernelRuntime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpExecClass {
    PureReadonly,
    ReadQuery,
    Mutating,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnExitMode {
    Continue,
    EndTurnAlways,
    EndTurnWhenSelfTask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamType {
    Str,
    Int,
    Num,
    Bool,
    StrEnum(&'static [&'static str]),
    StrArray,
    IntArray,
    BoolMap,
    StrMap,
    Obj(&'static [ParamSpec]),
    ObjArray(&'static [ParamSpec]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParamSpec {
    pub name: &'static str,
    pub ty: ParamType,
    pub required: bool,
    pub desc: &'static str,
    pub visible_roles: RoleSurfaceMask,
}

const fn req(name: &'static str, ty: ParamType, desc: &'static str) -> ParamSpec {
    ParamSpec {
        name,
        ty,
        required: true,
        desc,
        visible_roles: RoleSurfaceMask::ALL,
    }
}
const fn opt(name: &'static str, ty: ParamType, desc: &'static str) -> ParamSpec {
    ParamSpec {
        name,
        ty,
        required: false,
        desc,
        visible_roles: RoleSurfaceMask::ALL,
    }
}
const fn opt_for(
    name: &'static str,
    ty: ParamType,
    desc: &'static str,
    visible_roles: RoleSurfaceMask,
) -> ParamSpec {
    ParamSpec {
        name,
        ty,
        required: false,
        desc,
        visible_roles,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionMeta {
    pub actor: &'static str,
    pub additional_actors: &'static [&'static str],
    pub guard: &'static str,
    pub source: &'static str,
}

const fn perm(actor: &'static str, guard: &'static str, source: &'static str) -> PermissionMeta {
    PermissionMeta {
        actor,
        additional_actors: &[],
        guard,
        source,
    }
}

const fn perm_with_additional_actors(
    actor: &'static str,
    additional_actors: &'static [&'static str],
    guard: &'static str,
    source: &'static str,
) -> PermissionMeta {
    PermissionMeta {
        actor,
        additional_actors,
        guard,
        source,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpContractRow {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub expose_to_model: bool,
    pub requires_active_ceo_node: bool,
    pub backend: OpBackend,
    pub exec_class: OpExecClass,
    pub turn_exit: TurnExitMode,
    pub roles: RoleSurfaceMask,
    pub permission: PermissionMeta,
    pub description: &'static str,
    pub params: &'static [ParamSpec],
}

#[allow(clippy::too_many_arguments)]
const fn row_full(
    name: &'static str,
    aliases: &'static [&'static str],
    expose_to_model: bool,
    requires_active_ceo_node: bool,
    backend: OpBackend,
    exec_class: OpExecClass,
    turn_exit: TurnExitMode,
    roles: RoleSurfaceMask,
    permission: PermissionMeta,
    description: &'static str,
    params: &'static [ParamSpec],
) -> OpContractRow {
    OpContractRow {
        name,
        aliases,
        expose_to_model,
        requires_active_ceo_node,
        backend,
        exec_class,
        turn_exit,
        roles,
        permission,
        description,
        params,
    }
}

const fn ws_ro(
    name: &'static str,
    roles: RoleSurfaceMask,
    p: PermissionMeta,
    desc: &'static str,
    params: &'static [ParamSpec],
) -> OpContractRow {
    row_full(
        name,
        &[],
        true,
        false,
        OpBackend::WorkspaceToolOp,
        OpExecClass::PureReadonly,
        TurnExitMode::Continue,
        roles,
        p,
        desc,
        params,
    )
}
const fn ws_mut(
    name: &'static str,
    roles: RoleSurfaceMask,
    p: PermissionMeta,
    desc: &'static str,
    params: &'static [ParamSpec],
) -> OpContractRow {
    row_full(
        name,
        &[],
        true,
        false,
        OpBackend::WorkspaceToolOp,
        OpExecClass::Mutating,
        TurnExitMode::Continue,
        roles,
        p,
        desc,
        params,
    )
}
const fn kr_ro(
    name: &'static str,
    roles: RoleSurfaceMask,
    p: PermissionMeta,
    desc: &'static str,
    params: &'static [ParamSpec],
) -> OpContractRow {
    row_full(
        name,
        &[],
        true,
        false,
        OpBackend::KernelRuntime,
        OpExecClass::ReadQuery,
        TurnExitMode::Continue,
        roles,
        p,
        desc,
        params,
    )
}
const fn kr_ro_alias(
    name: &'static str,
    aliases: &'static [&'static str],
    roles: RoleSurfaceMask,
    p: PermissionMeta,
    desc: &'static str,
    params: &'static [ParamSpec],
) -> OpContractRow {
    row_full(
        name,
        aliases,
        true,
        false,
        OpBackend::KernelRuntime,
        OpExecClass::ReadQuery,
        TurnExitMode::Continue,
        roles,
        p,
        desc,
        params,
    )
}
const fn kr_ro_compat(
    name: &'static str,
    roles: RoleSurfaceMask,
    p: PermissionMeta,
    desc: &'static str,
    params: &'static [ParamSpec],
) -> OpContractRow {
    row_full(
        name,
        &[],
        false,
        false,
        OpBackend::KernelRuntime,
        OpExecClass::ReadQuery,
        TurnExitMode::Continue,
        roles,
        p,
        desc,
        params,
    )
}
const fn kr_mut(
    name: &'static str,
    roles: RoleSurfaceMask,
    p: PermissionMeta,
    desc: &'static str,
    params: &'static [ParamSpec],
) -> OpContractRow {
    row_full(
        name,
        &[],
        true,
        false,
        OpBackend::KernelRuntime,
        OpExecClass::Mutating,
        TurnExitMode::Continue,
        roles,
        p,
        desc,
        params,
    )
}
const fn kr_mut_alias(
    name: &'static str,
    aliases: &'static [&'static str],
    roles: RoleSurfaceMask,
    p: PermissionMeta,
    desc: &'static str,
    params: &'static [ParamSpec],
) -> OpContractRow {
    row_full(
        name,
        aliases,
        true,
        false,
        OpBackend::KernelRuntime,
        OpExecClass::Mutating,
        TurnExitMode::Continue,
        roles,
        p,
        desc,
        params,
    )
}
const fn kr_mut_compat(
    name: &'static str,
    roles: RoleSurfaceMask,
    p: PermissionMeta,
    desc: &'static str,
    params: &'static [ParamSpec],
) -> OpContractRow {
    row_full(
        name,
        &[],
        false,
        false,
        OpBackend::KernelRuntime,
        OpExecClass::Mutating,
        TurnExitMode::Continue,
        roles,
        p,
        desc,
        params,
    )
}
const fn kr_exit(
    name: &'static str,
    exit: TurnExitMode,
    roles: RoleSurfaceMask,
    p: PermissionMeta,
    desc: &'static str,
    params: &'static [ParamSpec],
) -> OpContractRow {
    row_full(
        name,
        &[],
        true,
        false,
        OpBackend::KernelRuntime,
        OpExecClass::Mutating,
        exit,
        roles,
        p,
        desc,
        params,
    )
}
const fn kr_exit_ceo(
    name: &'static str,
    exit: TurnExitMode,
    roles: RoleSurfaceMask,
    p: PermissionMeta,
    desc: &'static str,
    params: &'static [ParamSpec],
) -> OpContractRow {
    row_full(
        name,
        &[],
        true,
        true,
        OpBackend::KernelRuntime,
        OpExecClass::Mutating,
        exit,
        roles,
        p,
        desc,
        params,
    )
}
const fn kr_exit_compat(
    name: &'static str,
    exit: TurnExitMode,
    roles: RoleSurfaceMask,
    p: PermissionMeta,
    desc: &'static str,
    params: &'static [ParamSpec],
) -> OpContractRow {
    row_full(
        name,
        &[],
        false,
        false,
        OpBackend::KernelRuntime,
        OpExecClass::Mutating,
        exit,
        roles,
        p,
        desc,
        params,
    )
}

use ParamType::{
    Bool, BoolMap, Int, IntArray, Num, Obj, ObjArray, Str, StrArray, StrEnum, StrMap,
};
use RoleSurfaceMask as R;
use TurnExitMode::{EndTurnAlways, EndTurnWhenSelfTask};

const SRC: &str = "crates/ha-config/src/op_contract_table.rs:1";
const PURPOSE_DESC: &str = "Optional concise human-readable purpose for this call";
const TASK_KINDS: &[&str] = &[
    "simple",
    "fast",
    "search",
    "discussion",
    "bug",
    "debug",
    "feature",
    "dev",
    "work",
    "coding",
];
const TICKET_KINDS: &[&str] = &[
    "simple",
    "fast",
    "search",
    "discussion",
    "bug",
    "debug",
    "feature",
    "dev",
    "work",
];
const DELIVERY_MODES: &[&str] = &["parallel", "queue", "steer"];
const BUG_KINDS: &[&str] = &["bug", "feature"];
const BUG_SOURCES: &[&str] = &["user", "patrol", "reviewer", "test", "runtime"];
const PATROL_CHECK_STATE_PARAMS: &[ParamSpec] = &[
    req(
        "status",
        StrEnum(&["ok", "degraded", "blocked", "unknown"]),
        "",
    ),
    req("stateSummary", Str, ""),
    opt("lastDelta", Str, ""),
    opt("nextCheckFocus", Str, ""),
    opt("updatedAt", Str, ""),
];
const PATROL_ACTION_ITEM_PARAMS: &[ParamSpec] = &[
    req("actionId", Str, ""),
    req("issueFound", Str, ""),
    req("remediationPlan", Str, ""),
    opt("owner", Str, ""),
    opt("trackingId", Str, ""),
    req(
        "status",
        StrEnum(&["open", "in_progress", "blocked", "verified_closed"]),
        "",
    ),
    opt("nextCheckItem", Str, ""),
];
const PLAN_STEP_PARAMS: &[ParamSpec] = &[
    opt("id", Str, ""),
    req("title", Str, ""),
    req(
        "status",
        StrEnum(&[
            "pending",
            "in_progress",
            "done",
            "edited",
            "removed",
            "failed",
            "skipped",
        ]),
        "",
    ),
];
const IMAGE_ATTACHMENT_PARAMS: &[ParamSpec] = &[
    opt("id", Str, ""),
    opt("name", Str, ""),
    req("mimeType", Str, ""),
    req("dataUrl", Str, ""),
    opt("sizeBytes", Int, ""),
];
const APPROVAL_ROUTE_OVERRIDE_PARAMS: &[ParamSpec] = &[
    req("role", Str, "ConsoleAgentRole (e.g. 'implicit', 'explicit', 'ceo')."),
    req("trigger", Str, "ApprovalTrigger name."),
    req("route", Str, "ApprovalRouteTarget name."),
    req("requiresHuman", Bool, "Whether this route requires human adjudication."),
    opt("rationale", Str, "Optional rationale for the override."),
];
const DESIGN_PARTICIPANT_PARAMS: &[ParamSpec] = &[
    req("id", Str, ""),
    req("name", Str, ""),
    req("providerId", Str, ""),
    req("model", Str, ""),
    opt("effort", Str, ""),
];
const APPROVAL_INBOX_RESOLVE_ITEM_PARAMS: &[ParamSpec] = &[
    req("taskId", Str, ""),
    req("decision", Str, ""),
    opt("note", Str, ""),
];
const DELIVERY_OUTCOMES: &[&str] = &[
    "investigated_only",
    "plan_proposed",
    "executed_pending_review",
    "verified_delivered",
    "rejected",
    "handed_off",
];
const SWARM_ROLES: &[&str] = &["", "lead", "worker", "reviewer", "auditor"];
const SWARM_SHARD_PARAMS: &[ParamSpec] = &[
    req("title", Str, "Shard task title."),
    req("directive", Str, "Shard-specific objective, files, and acceptance criteria."),
    opt("writeScope", StrArray, "Optional suggested file/directory paths owned by this shard."),
    opt("dependsOn", StrArray, "Optional upstream taskIds gating this shard."),
    opt("bugIds", StrArray, "Optional Bug/Feature IDs for this shard."),
    opt("providerId", Str, "Optional providerId override for this shard."),
    opt("modelOverride", Str, "Optional model override for this shard."),
    opt("workspaceCwd", Str, "Shared root task worktree for this shard. Inherit it when already bound."),
];
const SWARM_SPAWN_PARAMS: &[ParamSpec] = &[
    req("title", Str, "Short human-readable task or subagent title."),
    req("directive", Str, "Self-contained objective, constraints, and acceptance criteria."),
    opt("role", StrEnum(SWARM_ROLES), "Explicit omits role to spawn the Implicit Leader. The Leader assigns 'worker' for read-only Reader or writable Author slices, 'reviewer' for independent review, or 'auditor' for read-only audit."),
    opt("subagentRole", StrEnum(SWARM_ROLES), "Alias for role."),
    opt("taskKind", StrEnum(TASK_KINDS), "Top-level Explicit -> Implicit dispatch classification only: simple/fast/search/discussion (no archive needed) or bug/debug/feature/dev/work (requires valid open Bug/Feature). Internal subagents (role='worker'|'reviewer'|'auditor') omit taskKind because classification is owned internally by role and parent task."),
    opt("deliveryMode", StrEnum(DELIVERY_MODES), "Dispatch mode: parallel (default), queue (serialize behind active/afterTaskId), steer (preempt & redirect targetTaskId)."),
    opt("targetTaskId", Str, "Target running taskId when deliveryMode='steer'."),
    opt("afterTaskId", Str, "Optional predecessor taskId when deliveryMode='queue'."),
    opt("toAgentKey", Str, "Optional target agent key (e.g. '<projectId>:explicit' for cross-project delegation)."),
    opt("leaderAgentKey", Str, "Optional Implicit Leader agent key for the root execution task."),
    opt("parentTaskId", Str, "Optional explicit parent taskId override."),
    opt("dependsOn", StrArray, "Only settled/completed task IDs whose results are required to start (just-in-time dispatch rejects unfinished or dead upstream dependencies). Independent investigations can read the same files in parallel."),
    opt("dependencyRequirements", StrMap, "Optional taskId to submitted|accepted|verified requirement map for individual dependsOn edges; omitted edges retain legacy success behavior."),
    opt("requiresManagerAcceptance", Bool, "When true, request a Manager decision after the execution turn; the Manager can use task.accept or task.reject on the submitted result."),
    opt("writeScope", StrArray, "Optional suggested file, directory, or git worktree paths for responsibility and conflict coordination."),
    opt("workspaceCwd", Str, "Share one Git worktree across the delivery. Supply its path if the parent still points to the main checkout."),
    opt("ticketId", Str, "Optional existing Ticket ID to bind/reuse instead of minting a new trace ticket."),
    opt("bugIds", StrArray, "Optional BUG-... / FEAT-... IDs for post-hoc ledger tracking (auto-inherited from parent if omitted)."),
    opt("providerId", Str, "Optional alternative providerId override."),
    opt("forkFromTaskId", Str, "Same-project source reference only. Read evidence on demand via swarm.read(taskId=..., includeTranscript=false)."),
    opt("shards", ObjArray(SWARM_SHARD_PARAMS), "Preferred for parallel fan-out: spawn multiple sibling tasks in parallel under the same role and parent in a single call."),
];

// @table:config object=OperationContract module=op_contract_table
pub const OPERATION_CONTRACT_TABLE: &[OpContractRow] = &[
    // 1. Workspace & Code Intelligence Operators (9)
    ws_ro("read_file", R::ALL, perm("all_agents", "sandbox_read", SRC),
        "Read a text file in the workspace (alias: file.read).",
        &[req("path", Str, ""), opt("purpose", Str, PURPOSE_DESC)]),
    ws_ro("read_image", R::ALL, perm("all_agents", "sandbox_read", SRC),
        "Read a local image file (png/jpg/jpeg/webp/gif) on demand. Image bytes are sent ONLY in the next single model request; subsequent turns retain only a text placeholder. Re-call read_image if needed.",
        &[req("path", Str, "Local image file path (absolute or relative to workspace)."), opt("purpose", Str, PURPOSE_DESC)]),
    ws_mut("write_file", R::WORKSPACE_WRITERS, perm("exec_agents", "sandbox_write_scope", SRC),
        "Create or overwrite a file in the workspace (alias: file.write).",
        &[req("path", Str, ""), req("content", Str, ""), opt("purpose", Str, PURPOSE_DESC)]),
    ws_mut("edit_file", R::WORKSPACE_WRITERS, perm("exec_agents", "sandbox_write_scope", SRC),
        "Replace an exact substring in a file (alias: file.edit).",
        &[req("path", Str, ""), req("oldText", Str, ""), req("newText", Str, ""), opt("purpose", Str, PURPOSE_DESC)]),
    ws_mut("exec_command", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "sandbox_and_safety_guard", SRC),
        "Unified single-track workspace shell execution (alias: shell). Fast commands (<=5s) return inline synchronously; commands exceeding 5s (or managed=true) losslessly auto-detach into a background ManagedExecJob without restarting the process and return jobId—immediately call turn.end(outcome=\"succeeded\") to sleep until coalesced terminal interrupt delivery wakes you (never spin-poll exec.status in the same turn).",
        &[req("command", Str, ""), opt("purpose", Str, PURPOSE_DESC), opt("timeoutMs", Int, "Optional total timeout override in milliseconds (defaults to 180000ms = 3m, or 600000ms when managed=true; max 3600000ms)."), opt("timeoutSecs", Int, "Optional total timeout override in seconds (defaults to 180s, or 600s when managed=true; max 3600s)."), opt("managed", Bool, "If true, skip the 5s sync grace window and detach at 0ms immediately returning jobId; otherwise auto-detaches losslessly if still running after 5s."), opt("wakePolicy", StrEnum(&["each", "all"]), "Interrupt wakeup policy once detached: 'each' (default; coalesces sibling completions within 30s, or wakes immediately when remaining_running==0) or 'all' (wait for all running jobs of this task to finish before waking).")]),
    ws_ro("code.search", R::ALL, perm("all_agents", "readonly_code_intel", SRC),
        "Fast in-process Rust text & non-code locator (.md, .toml, .json, logs, code).",
        &[req("query", Str, ""), opt("scope", Str, ""), opt("limit", Num, "")]),
    ws_ro("code.symbols", R::ALL, perm("all_agents", "readonly_code_intel", SRC),
        "In-process Rust symbol declarations, imports, and cross-file references (TS/JS, Rust, Python, C++).",
        &[opt("symbol", Str, ""), opt("scope", Str, ""), opt("language", Str, ""), opt("file", Str, ""), opt("limit", Num, "")]),
    ws_ro("code.calls", R::ALL, perm("all_agents", "readonly_code_intel", SRC),
        "In-process Rust call-graph / DAG tracer returning known and unresolved edges.",
        &[req("entrySymbol", Str, ""), opt("entryFile", Str, ""), opt("direction", Str, ""), opt("maxDepth", Num, ""), opt("scope", Str, "")]),
    ws_ro("code.value_flow", R::ALL.without(R::MEMORY), perm("all_agents", "readonly_code_intel", SRC),
        "In-process Rust value-flow tracer (write, mutate, param, return, read).",
        &[req("anchorSymbol", Str, ""), opt("anchorFile", Str, ""), opt("direction", Str, ""), opt("scope", Str, "")]),
    ws_ro("code.query", R::ALL, perm("all_agents", "readonly_code_intel", SRC),
        "1-shot in-process Rust composite locator returning declarations, refs, callers/callees, value-flow, and Markdown/text matches.",
        &[req("symbol", Str, ""), opt("scope", Str, ""), opt("file", Str, ""), opt("maxDepth", Num, ""), opt("limit", Num, "")]),

    // 2. Unified Swarm Orchestration Primitives (4 canonical model primitives + aliases)
    kr_mut_alias("swarm.spawn", &["task.create"], R::ORCH, perm("ceo", "explicit_or_ceo_target_only", SRC),
        "Spawn managed task or parallel subagents (alias: task.create). Explicit delegates engineering execution to Implicit leader for just-in-time worker/reviewer fan-out.",
        SWARM_SPAWN_PARAMS),
    kr_mut_alias("swarm.send", &["comm.send"], R::CONSOLE_ALL, perm("all_agents", "explicit_coalesce_only", SRC),
        "Steer/message a task or deliver cross-project message (alias: comm.send).",
        &[opt("taskId", Str, "Target taskId to steer."), opt("toAgentKey", Str, "Target agent key."), opt("subject", Str, ""), opt("message", Str, "Message text."), opt("body", Str, "Alias for message."), opt("directive", Str, "Alias for message."), opt("deliveryMode", StrEnum(&["steer", "queue"]), "Delivery mode."), opt("deliveryEventId", Str, "Idempotent delivery ID."), opt("wake", Bool, "Wake recipient."), opt("autoFix", Bool, "")]),
    kr_ro_alias("swarm.list", &["scope.status", "board.read"], R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "Unified Swarm overview: tasks, slots, board lanes, tickets/bugs, and approvals (aliases: scope.status, board.read).",
        &[opt("projectId", Str, ""), opt("onlySubagents", Bool, "List direct child subagents only."), opt("includeTickets", Bool, "Include project tickets/bugs."), opt("includeHistory", Bool, "Include recent terminal tasks."), opt("limit", Num, "")]),
    kr_ro_alias("swarm.read", &["task.inspect"], R::ALL_NON_DESIGN, perm("all_agents", "scoped_read", SRC),
        "Read detailed state, review receipt, or ticket record (alias: task.inspect). For checkpoint tree/history or saved live-turn traces, use checkpoint.tree / checkpoint.read.",
        &[opt("taskId", Str, ""), opt("checkpointId", Str, ""), opt("indexId", Str, ""), opt("ticketId", Str, ""), opt("includeTranscript", Bool, "Include recent turn messages.")]),
    kr_mut_alias("swarm.post", &["board.post"], R::ALL_NON_DESIGN, perm("all_agents", "explicit_coalesce_only", SRC),
        "Post timestamped message to Swarm Board with mentions and screenshot evidence.",
        &[req("text", Str, "Message text."), opt("kind", StrEnum(&["progress", "brief", "question", "handoff", "blocker", "note"]), "Message kind."), opt("mentions", StrArray, "Mentioned taskId or role targets.")]),
    kr_ro_alias("swarm.board", &["board.messages"], R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "Read shared Swarm Board stream and optional member roster.",
        &[opt("since", Int, "Board seq cursor."), opt("seqs", IntArray, "Exact seq numbers."), opt("limit", Num, "Max messages."), opt("includeRoster", Bool, "Include live member roster.")]),
    kr_mut("swarm.model", R::ORCH, perm("explicit", "non_closed_only", SRC),
        "Switch a non-running task's providerId / model.",
        &[req("taskId", Str, "Target taskId."), opt("providerId", Str, "New providerId."), opt("model", Str, "New model."), opt("reason", Str, "Reason."), opt("resume", Bool, "Resume immediately.")]),

    // 3. Read inbox details on demand. Inbox claim/complete are kernel-automated and compat-only.
    kr_ro("inbox.list", R::ORCH.or(R::MEMORY), perm("all_agents", "readonly_query", SRC),
        "Read priority inbox details and item IDs on demand. Listing does not claim or complete items.",
        &[opt("category", StrEnum(&["resource", "approval", "task", "memory", "watchdog"]), ""), opt("includeDone", Bool, "")]),
    kr_mut_compat("inbox.claim", R::ORCH.or(R::MEMORY), perm("explicit", "inbox_fsm_claim", "crates/ha-operators/src/fsm/inbox_fsm_op.rs:20"),
        "Compat: kernel auto-claims presented queued inbox items.",
        &[req("ids", StrArray, "")]),
    kr_mut_compat("inbox.complete", R::ORCH.or(R::MEMORY), perm("explicit", "inbox_fsm_complete", "crates/ha-operators/src/fsm/inbox_fsm_op.rs:20"),
        "Compat: kernel auto-completes handled inbox items on turn settle.",
        &[req("ids", StrArray, ""), opt("dismiss", Bool, "")]),
    kr_ro_compat("session.list", R::MGR_PATROL.or(R::MEMORY).or(R::AUDITOR), perm("all_agents", "readonly_query", SRC),
        "Compat: swarm.list(includeHistory=true).",
        &[opt("projectId", Str, ""), opt("limit", Num, "")]),
    kr_ro_compat("ticket.list", R::CONSOLE_ALL.or(R::SUB_AUDITOR).or(R::SUB_WORKER), perm("all_agents", "readonly_query", SRC),
        "Compat: swarm.list(includeTickets=true).",
        &[opt("projectId", Str, "")]),
    kr_ro("comm.inbox", R::CONSOLE_ALL, perm("all_agents", "readonly_query", SRC),
        "Read messages from other agents, including their bodies. Include previously read messages only when needed.",
        &[opt("includeRead", Bool, "Include read messages (default false).")]),
    kr_exit_compat("task.handoff", EndTurnWhenSelfTask, R::MGR.or(R::IMPLICIT), perm("explicit", "owner_epoch_cas", SRC),
        "Compat: CAS ownerEpoch handoff.",
        &[opt("taskId", Str, ""), req("toOwner", Str, ""), req("stage", Str, ""), opt("reason", Str, ""), opt("note", Str, "")]),
    kr_mut_compat("task.resume", R::MGR.or(R::IMPLICIT), perm("explicit", "live_or_paused_only", "crates/ha-operators/src/fsm/task_fsm_op.rs:93"),
        "Compat: swarm.send.",
        &[req("taskId", Str, ""), opt("directive", Str, "")]),
    kr_mut_compat("task.update", R::ORCH, perm("explicit", "non_closed_only", "crates/ha-operators/src/fsm/task_fsm_op.rs:413"),
        "Compat: swarm.send / plan.update.",
        &[req("taskId", Str, ""), opt("title", Str, ""), opt("progressNote", Str, ""), opt("directive", Str, ""), opt("deliveryMode", StrEnum(&["steer", "queue"]), ""), opt("stage", Str, "")]),
    kr_mut("task.set_title", R::MGR, perm("explicit", "non_closed_only", "crates/ha-operators/src/fsm/task_fsm_op.rs:413"),
        "Set a concise, intent-accurate requirement title (8-24 chars, plain text) for the user's current task—never copy or truncate raw user input or markdown headings. Emit this in your very first structured tool batch on every new natural-language user request (can run in parallel with read_file/swarm.list/ask.user/swarm.spawn/task.close).",
        &[req("title", Str, "Concise plain-text title (8-24 chars) summarizing the user's actual requirement intent."), opt("taskId", Str, "Optional target taskId; omit or pass \"\" to name your current root requirement/session task."), opt("sessionTitle", Str, "Optional short project/session name when auto-naming an unlocked workspace.")]),
    kr_mut("task.accept", R::MGR.or(R::IMPLICIT), perm_with_additional_actors("explicit", &["implicit"], "manager_current_delivery_only", "crates/ha-runtime/src/dispatch/task/mutate.rs"),
        "Accept the currently submitted task result as an internal Manager decision. This does not resolve a Bug or Ticket and does not create human approval or formal engineering verification.",
        &[req("taskId", Str, ""), opt("deliveryEventId", Str, "Optional submitted checkpoint ID (defaults to target task's latest submitted checkpoint)."), opt("deliveryVersion", Num, "Optional submitted delivery version (defaults to target task's current deliveryVersion).")]),
    kr_mut("task.reject", R::MGR.or(R::IMPLICIT), perm_with_additional_actors("explicit", &["implicit"], "manager_current_delivery_only", "crates/ha-runtime/src/dispatch/task/mutate.rs"),
        "Reject the current submitted task result and resume the same task in its existing workspace. A first decision requires a reason. Replaying the same deliveryEventId and deliveryVersion is idempotent; reason may be omitted on that replay. Replaying an old rejection does not resume a newer, already admitted, running, or terminal task.",
        &[req("taskId", Str, "Task whose submitted result is being decided."), opt("deliveryEventId", Str, "Optional submitted checkpoint ID (defaults to target task's latest submitted checkpoint)."), opt("deliveryVersion", Num, "Optional submitted delivery version (defaults to target task's current deliveryVersion)."), opt("reason", Str, "Required for a first rejection. Omit only when idempotently replaying the same recorded rejection tuple.")]),

    // 4. Workspace, External Gateway, Policy & Formal Task Closure (4)
    kr_mut("qqbot.send", R::MGR_PATROL, perm("explicit", "configured_channel_only", SRC),
        "Send text, image, or file to paired QQ user via external gateway.",
        &[opt("text", Str, "Text message or caption."), opt("imagePath", Str, "Local image path."), opt("filePath", Str, "Local file path."), opt("fileName", Str, "Display filename.")]),
    kr_mut("workspace.create", R::CEO, perm("ceo", "explicit_project_registration", SRC),
        "Create and register new workspace and initial project + Explicit Agent (CEO only).",
        &[opt("name", Str, "Workspace name."), req("cwd", Str, "Absolute directory path."), opt("projectName", Str, "Project name."), opt("createIfMissing", Bool, "Create directory if missing."), opt("machineId", Str, "ZTerm machine ID."), opt("machineName", Str, "Machine name.")]),
    kr_mut("policy.manage", R::MGR, perm("explicit", "explicit_or_ceo_policy", SRC),
        "Inspect or update scope-bound permission policy and allowed paths.",
        &[req("action", StrEnum(&["inspect", "update_policy", "add_allowed_path", "remove_allowed_path"]), "Policy action."), opt("scope", StrEnum(&["global", "project"]), "Scope."), opt("projectId", Str, "Project ID."), opt("path", Str, "Filesystem path."), opt("roleSandboxUnrestricted", BoolMap, "Sandbox overrides."), opt("roleWriteScopeExtendsSandbox", BoolMap, "WriteScope extensions."), opt("approvalRouteOverrides", ObjArray(APPROVAL_ROUTE_OVERRIDE_PARAMS), "Approval routing overrides.")]),
    kr_exit("task.close", EndTurnWhenSelfTask, R::MGR.or(R::AUDITOR).or(R::DESIGN_BOTH), perm("explicit", "no_live_subtasks", "crates/ha-operators/src/fsm/task_fsm_op.rs:297"),
        "Formally close completed task (enforces independent ReviewReceipt gate on code/debug delivery). Closing your own root Explicit/CEO task (taskId=\"\") commits the terminal checkpoint, publishes the single user-visible structured Summary card, cascade-closes delivered children, and ends the turn immediately. Internal roles (Auditor/Design) close without userReply.",
        &[opt("taskId", Str, "Target taskId to close. Omit or pass \"\" to close your own root session and automatically cascade-close delivered children."), opt("outcome", Str, ""), opt("deliveryOutcome", StrEnum(DELIVERY_OUTCOMES), "Delivery outcome."), req("summary", Str, "Concise one-sentence executive summary recorded on the checkpoint."), opt_for("userReply", Str, "User-facing final Summary for your own root session closure (taskId=\"\"). Required when closing your own succeeded Explicit/CEO task; forbidden on internal child tasks. Must directly present the final deliverable/conclusions, locations, verification evidence, and open decisions.", R::MGR)]),

    // 5. Escalation & Single-Hop Approval (7)
    kr_mut("user.reply", R::MGR, perm("explicit", "same_channel_reply", SRC),
        "Post concise human reply or progress update to session chat without ending turn.",
        &[req("message", Str, "Message for user."), opt("focus", Str, "UI live status phrase."), opt("kind", StrEnum(&["ack", "progress", "update"]), "Message kind.")]),
    kr_exit_ceo("ask.user", EndTurnAlways, R::MGR.or(R::AUDITOR), perm("explicit", "active_ceo_node_only", "crates/ha-operators/src/fsm/turn_tool_policy_op.rs:68"),
        "Single-track human confirmation & escalation tool (ASK_USER_BRIEF_MODE_TABLE): use mode=\"spec_confirm\" before dispatching requirement tasks (filling specSummary, executionPlan, acceptanceCriteria, options, plus optional openQuestions/recommended), or mode=\"approval_blocker\" (default) for mid-execution blockers/high-risk permissions (filling all 6 approval fields and options). Never call on ordinary Q&A.",
        &[opt("mode", StrEnum(&["approval_blocker", "spec_confirm"]), "Confirmation mode: 'spec_confirm' (pre-dispatch requirement spec confirmation) or 'approval_blocker' (default, mid-execution blocker/permission)."), opt("specSummary", Str, "Required for mode='spec_confirm': concise restatement of requirement scope & target."), opt("executionPlan", Str, "Required for mode='spec_confirm': key technical decisions & execution approach."), opt("acceptanceCriteria", Str, "Required for mode='spec_confirm': verification criteria & boundaries."), opt("openQuestions", Str, "Optional for mode='spec_confirm': uncertain trade-offs or ambiguities to confirm."), opt("recommended", Str, "Optional for mode='spec_confirm': recommended default choice."), opt("approvalItem", Str, "Required for mode='approval_blocker': approval item."), opt("background", Str, "Required for mode='approval_blocker': background."), opt("doneSoFar", Str, "Required for mode='approval_blocker': work done so far."), opt("blocker", Str, "Required for mode='approval_blocker': current blocker."), opt("whyHumanRequired", Str, "Required for mode='approval_blocker': why human required."), opt("whyAgentCannotDo", Str, "Required for mode='approval_blocker': why agent cannot self-resolve."), req("options", StrArray, "Actionable options."), opt("question", Str, "Summary headline question."), opt("multiSelect", Bool, "Multi-select flag.")]),
    kr_exit("ask.agent", EndTurnAlways, R::ALL_NON_DESIGN.without(R::AUDITOR).without(R::SUB_AUDITOR), perm("implicit", "routes_to_creator_only", SRC),
        "Ask upstream issuer for clarification or decision.",
        &[req("question", Str, "Question text."), opt("options", StrArray, "Candidate options.")]),
    kr_exit("permission.request", EndTurnAlways, R::IMPLICIT.or(R::SUB_WORKER), perm("implicit", "routes_to_explicit_or_human", SRC),
        "Escalate permission block to upstream issuer.", &[req("reason", Str, "Reason.")]),
    kr_mut("approval.approve", R::MGR.or(R::IMPLICIT), perm("explicit", "human_channel_for_human_only", "crates/ha-operators/src/fsm/task_fsm_op.rs:341"),
        "Approve blocked or waiting child task.", &[req("taskId", Str, "Task ID."), opt("note", Str, "Note.")]),
    kr_mut("approval.reject", R::MGR.or(R::IMPLICIT), perm("explicit", "preserves_contract_for_manager", "crates/ha-operators/src/fsm/task_fsm_op.rs:341"),
        "Reject child task approval and close task.", &[req("taskId", Str, "Task ID."), opt("note", Str, "Note.")]),
    kr_mut("approval.escalate", R::MGR.or(R::IMPLICIT), perm("explicit", "requires_existing_approval", "crates/ha-operators/src/fsm/task_fsm_op.rs:341"),
        "Escalate pending approval to human decision.", &[req("taskId", Str, "Task ID."), opt("note", Str, "Note.")]),

    // 6. Memory Curation (2)
    kr_mut("memory.commit_default", R::MEMORY.or(R::PATROL), perm("memory", "memory_root_only", SRC),
        "Commit a non-conflicting factual observation or patrol delta/pattern into Layer 1 stream memory.",
        &[opt("projectId", Str, ""), req("title", Str, ""), req("content", Str, "")]),
    kr_mut("memory.propose_approval", R::MEMORY, perm("memory", "human_approve_required", "crates/ha-operators/src/fsm/memory_approval_fsm_op.rs:27"),
        "Propose a curated memory, Ontology conflict resolution, or workflow Skill improvement for user approval (`user_preference`, `global_memory`, `project_memory`, or `erp_skill`).",
        &[req("scope", StrEnum(&["user_preference", "global_memory", "project_memory", "erp_skill"]), ""), opt("projectId", Str, ""), opt("targetSkill", Str, "Required when scope=\"erp_skill\": target Skill slug to update on approval."), req("title", Str, ""), req("content", Str, ""), opt("conflict", Str, "")]),

    // 7. Post-Hoc Bug & Ticket Ledger (8 model-exposed; ticket.resolve is the sole formal Review exit gate)
    kr_ro("bug.search", R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "Search local Bug & Feature ledger to link, reuse, or reopen historical issues.",
        &[opt("projectId", Str, "Project ID."), opt("query", Str, "Search query."), opt("kind", StrEnum(BUG_KINDS), "Bug kind."), opt("includeClosed", Bool, "Include closed issues.")]),
    kr_mut("bug.create", R::ORCH, perm("explicit", "project_scoped", SRC),
        "Record a Bug or Feature in project ledger and return canonical ID.",
        &[opt("projectId", Str, "Project ID."), req("kind", StrEnum(BUG_KINDS), "Bug or feature."), req("title", Str, "Title."), req("description", Str, "Description."), req("severity", StrEnum(&["p0", "p1", "p2", "p3"]), "Severity."), opt("source", StrEnum(BUG_SOURCES), "Source."), opt("tags", StrArray, "Tags."), opt("evidence", StrArray, "Evidence refs.")]),
    kr_mut("bug.reopen", R::ORCH, perm("explicit", "clears_stale_resolution", "crates/ha-operators/src/fsm/bug_fsm_op.rs:28"),
        "Reopen resolved/closed Bug or Feature with new evidence.",
        &[req("bugId", Str, "Bug ID."), req("reason", Str, "Reason."), opt("evidence", Str, "Evidence."), opt("source", StrEnum(BUG_SOURCES), "Source.")]),
    kr_mut("bug.update", R::ORCH, perm("explicit", "no_active_tickets_on_close", "crates/ha-operators/src/fsm/bug_fsm_op.rs:87"),
        "Update Bug/Feature status, resolution, or link ticket.",
        &[req("bugId", Str, "Bug ID."), opt("status", StrEnum(&["open", "in_progress", "reopened", "resolved", "closed"]), "Status."), opt("discard", Bool, "Discard flag."), opt("note", Str, "Note."), opt("evidence", Str, "Evidence."), opt("resolution", Str, "Resolution."), opt("linkedTicketId", Str, "Linked ticket ID.")]),
    kr_mut("ticket.create", R::MGR_PATROL, perm("explicit", "project_scoped", SRC),
        "Create independent collaboration Ticket requiring kind and valid open bugIds for engineering tasks.",
        &[opt("projectId", Str, "Project ID."), req("title", Str, "Title."), req("kind", StrEnum(TICKET_KINDS), "Ticket kind."), req("description", Str, "Description."), opt("bugIds", StrArray, "Required open bugIds."), opt("assigneeAgentKey", Str, "Assignee agent key.")]),
    kr_mut("ticket.update", R::ORCH, perm("explicit", "ticket_holder_only", SRC),
        "Update ticket status, linkedTaskId, or append note.",
        &[req("ticketId", Str, "Ticket ID."), opt("status", StrEnum(&["open", "in_progress"]), "Status."), opt("linkedTaskId", Str, "Linked task ID."), opt("note", Str, "Note.")]),
    kr_mut("ticket.resolve", R::MGR, perm("explicit", "ticket_resolve_guard", "crates/ha-operators/src/fsm/ticket_fsm_op.rs:181"),
        "Formal acceptance exit gate: resolve ticket with mandatory summary and verified ReviewReceipt.",
        &[req("ticketId", Str, "Ticket ID."), req("summary", Str, "Structured summary."), opt("resolution", Str, "Alias for summary."), opt("deliveryOutcome", StrEnum(DELIVERY_OUTCOMES), "Delivery outcome.")]),
    kr_mut("ticket.reject", R::MGR, perm("explicit", "active_ticket_only", "crates/ha-operators/src/fsm/ticket_fsm_op.rs:181"),
        "Return and reject ticket with mandatory summary/reason.",
        &[req("ticketId", Str, "Ticket ID."), req("summary", Str, "Reason/summary."), opt("reason", Str, "Alias for summary.")]),

    // 8. Patrol, Timers, Plan & Checkpoint Management (14)
    kr_mut("timer.schedule", R::ORCH, perm("all_agents", "bounded_timer", SRC),
        "Schedule a built-in one-shot timer (scheduleKind=\"once\", delaySecs) OR a project-level recurring timed task (scheduleKind=\"interval\"|\"daily\", intervalMinutes/timeOfDay, title, reason), or list/cancel timers (action=\"list\"|\"cancel\"). Single-project periodic tasks MUST use timer.schedule instead of spawning a per-project Patrol Agent.",
        &[opt("action", StrEnum(&["schedule", "list", "cancel"]), "Timer action: 'schedule' (default), 'list' (list pending timers for project), or 'cancel' (cancel by timerId)."), opt("timerId", Str, "Required when action='cancel': timerId to cancel."), opt("scheduleKind", StrEnum(&["once", "interval", "daily"]), "'once' (default one-shot wakeup after delaySecs), 'interval' (recurring every intervalMinutes), or 'daily' (recurring at HH:MM in timezone)."), opt("recurring", Bool, "When true, schedules a recurring project timer using intervalMinutes/timeOfDay."), opt("delaySecs", Int, "Seconds until one-shot timer wakeup (5..86400, default 180). MANDATORY for any wait > 120s instead of shell sleep."), opt("intervalMinutes", Int, "Recurring interval in minutes (1..43200) when scheduleKind='interval'."), opt("timeOfDay", Str, "Recurring daily time (24h HH:MM) when scheduleKind='daily'."), opt("weekdays", IntArray, "Optional ISO weekdays (1=Mon..7=Sun) for daily recurring timer."), opt("timezone", Str, "IANA timezone or fixed offset (defaults to 'Asia/Shanghai')."), opt("title", Str, "Optional short title for a recurring project timer."), opt("reason", Str, "What anchor/condition or periodic action to execute when woken."), opt("taskId", Str, "Optional taskId to wake for a one-shot timer."), opt("projectId", Str, "Optional projectId scope."), opt("deliverToAgentKey", Str, "Optional target agent key for recurring timer wakeup.")]),
    kr_ro("exec.status", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "scoped_read", SRC),
        "Diagnostic-only snapshot of detached shell/remote exec jobs on a subsequent turn (same-turn spin-polling on a Running job is rejected; call turn.end to wait for interrupt delivery).",
        &[opt("jobId", Str, "Optional specific managed exec jobId; omit to list all jobs for this task."), opt("tailLines", Int, "Optional number of trailing log lines to include (default 40, max 200).")]),
    kr_mut("exec.cancel", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "live_task_only", SRC),
        "Cancel a running managed async shell/remote exec job and terminate its process group.",
        &[req("jobId", Str, "Managed exec jobId to cancel."), opt("reason", Str, "Optional cancellation reason.")]),
    kr_ro("patrol.status", R::MGR_PATROL, perm("explicit", "readonly_query", SRC),
        "Inspect active patrol subscriptions and run a framework state-anomaly check.", &[]),
    kr_mut("patrol.subscribe", R::MGR, perm("explicit", "project_scoped", SRC),
        "Actively subscribe to periodic task-state patrol reports for dispatched tasks (remember to call patrol.unsubscribe when done).",
        &[opt("intervalSecs", Int, "Check interval in seconds (15..3600, default 120)."), opt("taskIds", StrArray, ""), opt("reason", Str, "Why this patrol subscription is needed.")]),
    kr_mut("patrol.unsubscribe", R::MGR, perm("explicit", "project_scoped", SRC),
        "Cancel an active periodic patrol subscription once monitored tasks are closed.", &[req("subscriptionId", Str, "")]),
    kr_mut("patrol.create", R::CEO, perm("ceo", "global_singleton_patrol", SRC),
        "Create and activate a Global persistent periodic Patrol Job (`global:patrol`, CEO only; single-project scheduled work MUST use recurring `timer.schedule` instead). Supports dual-track execution: set `scriptCommand` (`\"builtin:host-cluster-health\"` or consolidated shell script) so routine ticks run zero-token scripts and wake `global:patrol` ONLY on non-zero exit or `\"status\":\"alert\"`, plus low-frequency active project-by-project sweeps every `activeSweepEveryNRounds` under the `<= 2` background concurrency budget.",
        &[req("title", Str, "Short human-readable global patrol job title."), req("description", Str, "Semantic summary (what consolidated checks run, anomaly thresholds, escalation outcome)."), req("checkPrompt", Str, "Structured 4-section inspection template for active sweeps & alert diagnosis."), req("scheduleKind", StrEnum(&["interval", "daily"]), "'interval' for every N minutes/hours, or 'daily' for fixed HH:MM in timezone."), opt("intervalMinutes", Int, "Required when scheduleKind='interval' (1..43200)."), opt("timeOfDay", Str, "Required when scheduleKind='daily' (24h HH:MM)."), opt("weekdays", IntArray, "Optional ISO weekdays (1=Mon..7=Sun) for daily schedule; empty means every day."), opt("timezone", Str, "IANA timezone or fixed offset. Defaults to 'Asia/Shanghai'."), opt("targetProjectIds", StrArray, "Optional target project IDs sequentially inspected by `global:patrol`; empty sweeps all registered projects."), opt("scriptCommand", Str, "Optional Track-1 zero-token consolidated check script (`\"builtin:host-cluster-health\"` or shell command). Routine ticks run this script with 0 LLM tokens and wake `global:patrol` only on exit!=0 or alert JSON."), opt("scriptTimeoutSecs", Int, "Optional script execution timeout in seconds (5..600, default 120)."), opt("activeSweepEveryNRounds", Int, "Low-frequency active `global:patrol` sweep cadence when scriptCommand is set (default 12)."), opt("deliverToAgentKey", Str, "Target agent key to deliver discovered issues to (defaults to `<projectId>:explicit` or `global:ceo`)."), opt("runnerAgentKey", Str, "Optional patrol executor agent key (normalized to `global:patrol`)."), opt("independentPatrolAgent", Bool, "When true, binds runnerAgentKey to `global:patrol`."), opt("projectId", Str, "Optional legacy target projectId (merged into targetProjectIds under `global`)."), opt("enabled", Bool, "Whether the patrol job starts enabled (default true).")]),
    kr_ro("patrol.list", R::MGR_PATROL, perm("explicit", "readonly_query", SRC),
        "List configured global persistent periodic patrol jobs (filtered to jobs targeting the current project for Explicit, or all jobs for CEO / global:patrol).", &[opt("projectId", Str, "")]),
    kr_mut("patrol.update", R::MGR_PATROL, perm("explicit", "project_scoped", SRC),
        "Update an existing global patrol job's objective, consolidated `scriptCommand`/`activeSweepEveryNRounds`/`targetProjectIds`, `checkPrompt`/`playbookContent`, incremental delta state (`changed`, `deltaSummary`, `checkState`, `actionItems`), schedule, or CEO legacy reclassification (`reclassifyAs`: `\"project_timer\"` | `\"global_patrol\"`).",
        &[req("jobId", Str, ""), opt("targetProjectIds", StrArray, "Target project IDs sequentially swept by `global:patrol`."), opt("title", Str, ""), opt("description", Str, ""), opt("checkPrompt", Str, ""), opt("scheduleKind", StrEnum(&["interval", "daily"]), ""), opt("intervalMinutes", Int, ""), opt("timeOfDay", Str, ""), opt("weekdays", IntArray, ""), opt("timezone", Str, ""), opt("scriptCommand", Str, "Track-1 zero-token consolidated check script (`\"builtin:host-cluster-health\"` or shell command; pass empty string to clear)."), opt("scriptTimeoutSecs", Int, "Script timeout in seconds (5..600)."), opt("activeSweepEveryNRounds", Int, "Active `global:patrol` sweep every N script rounds (default 12)."), opt_for("reclassifyAs", StrEnum(&["project_timer", "global_patrol"]), "CEO triage action for legacy project-scoped patrol jobs: 'project_timer' converts to a project recurring timer; 'global_patrol' adopts into `global:patrol`.", R::CEO), opt("deliverToAgentKey", Str, ""), opt("runnerAgentKey", Str, ""), opt("independentPatrolAgent", Bool, ""), opt("enabled", Bool, ""), opt("checkState", Obj(PATROL_CHECK_STATE_PARAMS), ""), opt("actionItems", ObjArray(PATROL_ACTION_ITEM_PARAMS), ""), opt("changed", Bool, "Whether this patrol cycle detected a real change compared to last baseline."), opt("deltaSummary", Str, "One-line incremental delta summary for this cycle."), opt("playbookContent", Str, "Updated Markdown content for this patrol job's self-evolving rules & tips playbook.")]),
    kr_mut("patrol.silence", R::MGR_PATROL, perm("explicit", "extend_only_min_300s", "crates/ha-operators/src/patrol_pool_op.rs:117"),
        "Extend the silence/cooldown window for a noisy patrol source or job (minimum 300s, extend-only).",
        &[opt("sourceId", Str, "Target patrol event sourceId (or pass jobId alias)."), opt("jobId", Str, "Alias for sourceId when silencing a periodic patrol job."), opt("durationSecs", Int, "Silence window in seconds (minimum 300)."), opt("reason", Str, "Why this patrol source is being silenced.")]),
    kr_mut("patrol.delete", R::CEO, perm("ceo", "global_singleton_patrol", SRC),
        "Delete a persistent periodic patrol job by jobId (CEO only).", &[req("jobId", Str, "")]),
    kr_mut("patrol.trigger", R::MGR_PATROL, perm("explicit", "patrol_fsm_gate", "crates/ha-operators/src/fsm/patrol_fsm_op.rs:31"),
        "Immediately execute a configured patrol job once on demand.", &[req("jobId", Str, "")]),
    kr_mut("plan.update", R::ALL, perm("all_agents", "live_task_only", SRC),
        "Update the live checklist of sub-steps for the current task (supports pending, in_progress, done, edited, and removed steps) and optionally update the live one-line focus phrase.",
        &[opt("taskId", Str, ""), opt("focus", Str, "Optional short plain-language live status phrase shown in the UI. No IDs or internal jargon."), req("steps", ObjArray(PLAN_STEP_PARAMS), "")]),
    kr_ro("checkpoint.read", R::ALL_NON_DESIGN, perm("all_agents", "scoped_read", SRC),
        "Read saved checkpoints, abandoned branch notes, or paginated live-turn execution traces covered by a checkpoint/branch.",
        &[opt("taskId", Str, "Optional taskId; defaults to current task."), opt("checkpointId", Str, "Target checkpointId to inspect."), opt("indexId", Str, "Optional hierarchical indexId to expand."), opt("includeTrace", Bool, "When true, return paginated live-turn journal entries covered by this checkpoint/abandoned branch."), opt("offset", Int, "Pagination offset for trace entries (default 0)."), opt("limit", Int, "Max trace entries to return (default 40, max 100).")]),
    kr_ro("checkpoint.tree", R::ALL_NON_DESIGN, perm("all_agents", "scoped_read", SRC),
        "Inspect the checkpoint tree for the current (or target) task: active save spine, abandoned branches with lessons learned, unsaved live-turn step count, inflight children, remaining load budget, and allowed operations.",
        &[opt("taskId", Str, "Optional target taskId; defaults to current task.")]),
    kr_mut("checkpoint.save", R::EXEC_WRITERS, perm("explicit", "active_task_only", SRC),
        "Proactively save a verified reasoning milestone (game-save style compaction): captures current workspace fingerprint, commits the current live turn under activeCheckpointId, and resets live context to continue cleanly from this milestone.",
        &[req("title", Str, "Concise <= 50-char milestone title summarizing the verified state."), req("conclusion", Str, "Verified conclusion and current reasoning state to carry forward."), opt("verifiedFacts", StrArray, "Key verified evidence/paths/test outputs anchored to this milestone."), opt("nextGoal", Str, "Immediate next exploration or implementation step from this save.")]),
    kr_mut("checkpoint.load", R::EXEC_WRITERS, perm("explicit", "active_task_only", SRC),
        "Rewind your reasoning spine to an earlier Active checkpoint (or reload current activeCheckpointId to discard unsaved dead-end live steps). Marks abandoned branch nodes with your lessonLearned, stops/fences branch children when reclaimChildren=true (always cancels own inflight jobs/timers), injects automatic git/workspace diff against the saved fingerprint, and rebuilds context.",
        &[req("checkpointId", Str, "Target Active checkpointId to rewind and branch from."), req("reason", Str, "Concrete reason why the current path is a dead end or wrong assumption."), req("lessonLearned", Str, "Specific conclusion proved by the abandoned branch so future steps never repeat it."), opt("reclaimChildren", Bool, "Required true when the abandoned branch has live child tasks; stops and fences them before rewinding.")]),
    kr_ro("checkpoint.search", R::MGR, perm("explicit", "readonly_query", SRC),
        "Search and sort checkpoints by keyword, date (before / onDate), and time order (asc/desc) to locate records or preview candidates before pruning.",
        &[opt("keyword", Str, ""), opt("before", Str, "ISO date prefix e.g. 2026-12-02"), opt("onDate", Str, "ISO date prefix e.g. 2026-12-01"), opt("sort", StrEnum(&["desc", "asc"]), "")]),
    kr_mut("checkpoint.edit", R::MGR, perm("explicit", "active_task_only", SRC),
        "Edit a checkpoint's title (<=50 chars), summary, or detail.",
        &[opt("taskId", Str, ""), req("checkpointId", Str, ""), opt("title", Str, ""), opt("summary", Str, ""), opt("detail", Str, "")]),
    kr_mut("checkpoint.prune", R::MGR, perm("explicit", "active_task_only", SRC),
        "Remove checkpoints by checkpointIds, keyword, or date (before/onDate). Pass dryRun=true first to preview and confirm with the user before deleting.",
        &[opt("checkpointIds", StrArray, ""), opt("keyword", Str, ""), opt("before", Str, ""), opt("onDate", Str, ""), opt("dryRun", Bool, "")]),

    // 9. Edge Capabilities: Remote Cluster, Vault & Browser Bridge (7)
    kr_ro("remote.machines", R::EXEC_WRITERS, perm("explicit", "readonly_cluster_query", SRC),
        "Enumerate all connected ZTerm daemon machines and cluster peers with OS/arch, online state, silent-update capability, and whether local vault sudo credentials exist (passwords are never returned).",
        &[opt("purpose", Str, "")]),
    kr_mut("remote.exec", R::EDGE_EXEC.or(R::CEO), perm("explicit", "zterm_credential_and_safety", SRC),
        "Unified single-track remote shell execution via ZTerm (`zterm exec`). Fast remote commands (<=5s) return inline synchronously; commands exceeding 5s (or managed=true) losslessly auto-detach into a ManagedExecJob without restarting the remote command and return jobId—call turn.end(outcome=\"succeeded\") to sleep until coalesced terminal interrupt delivery wakes you.",
        &[req("device", Str, "Target machine / ZTerm device ID or name"), req("command", Str, "Shell command to execute on the remote machine"), opt("useSudo", Bool, "If true, inject stored sudo password from local machine vault via stdin"), opt("timeoutSec", Int, "Total timeout in seconds (defaults to 60s, or 600s when managed=true; max 3600s)"), opt("managed", Bool, "If true, skip the 5s sync grace window and detach at 0ms immediately returning jobId; otherwise auto-detaches losslessly if still running after 5s."), opt("wakePolicy", StrEnum(&["each", "all"]), "Interrupt wakeup policy once detached: 'each' (default; coalesces sibling completions within 30s, or wakes immediately when remaining_running==0) or 'all' (wait for all running jobs of this task to finish before waking)."), opt("purpose", Str, "Concise human-readable purpose for this remote command")]),
    kr_mut("node.upgrade", R::MGR, perm("ceo", "cluster_ota_only", SRC),
        "Trigger remote OTA upgrade on a target cluster node (`nodeId`) or across all silent-capable Linux/OpenWrt nodes (`nodeId=\"all\"`).",
        &[req("nodeId", Str, "Target peer nodeId, or \"all\" for fleet-wide upgrade"), opt("onlySilentPlatforms", Bool, "When nodeId=\"all\", skip macOS/Android manual-verification platforms (default true)"), opt("force", Bool, "Force remote upgrade even if same version (default true)"), opt("downloadUrl", Str, "Optional explicit binary download URL"), opt("version", Str, "Optional target version tag"), opt("restart", Bool, "Restart target daemon with auto-rollback after staging (default true)")]),
    kr_mut("vault.request_credential", R::MGR, perm("explicit", "explicit_only", SRC),
        "Pop up the local Password Vault dialog in the UI when a machine login, SSH, or sudo password is missing.",
        &[req("device", Str, "Target machine deviceId / key"), opt("machineName", Str, "Human-readable machine name"), opt("username", Str, "Account/username requiring a password"), opt("credentialKind", StrEnum(&["sudo", "ssh", "login"]), "Credential type (default login)"), opt("reason", Str, "Context explaining why login/password is needed"), opt("screenshotPath", Str, "Optional local image path to display as visual context"), opt("screenshotDataUrl", Str, "Optional data:image/... URL to display as visual context")]),
    kr_ro("browser.nodes", R::EDGE_EXEC.or(R::CEO), perm("explicit", "readonly_query", SRC),
        "List local and remote ZTerm machines with `browser-bridge` capability, active browser sessions, and bound remote-window targets.",
        &[opt("purpose", Str, "")]),
    kr_mut("browser.op", R::EDGE_EXEC.or(R::CEO), perm("explicit", "arbitrator_agent_active", "crates/ha-operators/src/browser_bridge_op.rs:332"),
        "Execute an atomic browser operation (`open`, `navigate`, `snapshot`, `click`, `fill`, `extract`, `screenshot`, `wait`, `close`, `status`) on the local or a remote machine via `zterm-daemon`.",
        &[opt("device", Str, "Target machine deviceId (omit or 'local' for local browser)"), req("sessionId", Str, "Stable browser session identifier"), req("op", StrEnum(&["open", "navigate", "snapshot", "click", "fill", "extract", "screenshot", "wait", "close", "status"]), ""), opt("url", Str, "URL for open/navigate/wait"), opt("selector", Str, "Target selector or ref for click/fill/wait"), opt("text", Str, "Input text for fill"), opt("script", Str, "Optional JS expression/function for extract"), opt("timeoutMs", Int, "Timeout in ms (default 15000)"), opt("spaceName", Str, "Optional ego-browser TaskSpace name"), opt("cdpPort", Int, "Optional Chrome CDP port fallback (default 9222)")]),
    kr_mut("browser.takeover", R::MGR, perm("explicit", "arbitrator_human_handoff", "crates/ha-operators/src/browser_bridge_op.rs:332"),
        "Hand over a local or remote browser session to human control via ZTerm's dedicated takeover page.",
        &[opt("device", Str, "Target machine deviceId (omit or 'local' for local browser)"), req("sessionId", Str, "Browser session identifier"), req("reason", Str, "Human-readable reason why takeover is needed"), opt("waitForResume", Bool, "If true, wait for human to click release_to_agent and return fresh page state (default true)"), opt("timeoutSec", Int, "Max wait seconds when waitForResume=true (default 300, max 1800)")]),

    // 10. Reviewer Report & Unconditional Turn Yield (2)
    kr_mut("review.write_report", R::SUB_REVIEWER, perm("reviewer", "review_md_contract", SRC),
        "Independent Reviewer ONLY: writes your standalone Markdown review report to `~/.humanagent/reviews/<ticket-or-task>.md` and returns the verified `reportPath` required when finishing a review turn.",
        &[opt("title", Str, "Optional report heading."), req("content", Str, "Mandatory full Markdown review report (verified files, Gate 1 correctness evidence, Gate 2 plan conformance, and itemized blocking defects with a concrete fix if rejected). Separate optional suggestions from blocking defects; label them advisory and state that they do not affect an otherwise `ok` verdict or require rework.")]),
    kr_exit("turn.end", EndTurnAlways, R::ALL, perm("all_agents", "turn_end_authority_conservation", "crates/ha-operators/src/fsm/object_coupling_table.rs:1"),
        "Commit a 3-layer checkpoint and end the current reasoning turn once execution responsibility has a valid destination (handed off, returned to creator, or parked in a recoverable wait).",
        &[req("outcome", StrEnum(&["succeeded", "failed", "stopped"]), ""), opt_for("verdict", StrEnum(&["ok", "rejected"]), "Required for independent Reviewer subagents: explicitly declare 'ok' (approved) or 'rejected' (blocking defects found).", R::SUB_REVIEWER), opt_for("reportPath", Str, "Required for independent Reviewer subagents: standalone .md report path returned by review.write_report.", R::SUB_REVIEWER), opt("title", Str, ""), req("summary", Str, "Mandatory non-empty summary committed to checkpoint / returned to issuer."), opt("detail", Str, ""), opt("purpose", Str, ""), opt("process", Str, ""), opt("result", Str, ""), opt_for("userSummary", Str, "Optional concise progress/standby note shown to the user when Explicit/CEO yields turn via turn.end.", R::MGR), opt("deliveryOutcome", StrEnum(DELIVERY_OUTCOMES), "Optional structured delivery state recorded on this turn checkpoint."), opt("waitSinceBoardSeq", Int, "Highest Swarm Board seq observed by caller before parking; unseen matching posts wake the task immediately without lost wakeups."), opt("wakeOn", StrEnum(&["mentions", "any"]), "Board wakeup filter when waiting: 'mentions' (default, wakes on @self/@role/@all) or 'any' (wakes on any new post).")]),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionLawRow {
    pub id: &'static str,
    pub actor: &'static str,
    pub channel: &'static str,
    pub target: &'static str,
    pub effect: &'static str,
    pub guard: &'static str,
    pub source: &'static str,
}

const fn law(
    id: &'static str,
    actor: &'static str,
    channel: &'static str,
    target: &'static str,
    effect: &'static str,
    guard: &'static str,
    source: &'static str,
) -> PermissionLawRow {
    PermissionLawRow {
        id,
        actor,
        channel,
        target,
        effect,
        guard,
        source,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpUiOpContractRow {
    pub route: &'static str,
    pub guard: &'static str,
    pub source: &'static str,
    pub params: &'static [ParamSpec],
}

const fn http_op(
    route: &'static str,
    guard: &'static str,
    params: &'static [ParamSpec],
) -> HttpUiOpContractRow {
    HttpUiOpContractRow {
        route,
        guard,
        source: "crates/ha-server/src/routes/resource_op.rs:1",
        params,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpOpContractRow {
    pub method: &'static str,
    pub read_only: bool,
    pub guard: &'static str,
    pub source: &'static str,
    pub params: &'static [ParamSpec],
}

const fn acp_op(
    method: &'static str,
    read_only: bool,
    guard: &'static str,
    params: &'static [ParamSpec],
) -> AcpOpContractRow {
    AcpOpContractRow {
        method,
        read_only,
        guard,
        source: "crates/ha-server/src/acp.rs:1",
        params,
    }
}

// @table:permissions object=PermissionLaw module=op_contract_table
pub const ARCHITECTURAL_PERMISSION_LAW_TABLE: &[PermissionLawRow] = &[
    law(
        "law_implicit_no_self_close",
        "implicit",
        "agent",
        "task.close",
        "deny",
        "subagent_cannot_self_close",
        SRC,
    ),
    law(
        "law_implicit_no_ask_user",
        "implicit",
        "agent",
        "ask.user",
        "deny",
        "implicit_must_use_ask_agent",
        "crates/ha-operators/src/fsm/task_fsm_op.rs:341",
    ),
    law(
        "law_auditor_no_ask_agent",
        "auditor",
        "agent",
        "ask.agent",
        "deny",
        "readonly_auditor_isolation",
        "crates/ha-operators/src/fsm/turn_tool_policy_op.rs:1",
    ),
    law(
        "law_memory_no_fs_write",
        "memory",
        "agent",
        "filesystem.write",
        "deny",
        "memory_root_only",
        SRC,
    ),
    law(
        "law_acp_explicit_target_only",
        "external_acp",
        "acp",
        "task.create",
        "allow",
        "explicit_only_target_gate",
        "crates/ha-runtime/src/task_lifecycle/create.rs:1",
    ),
];

// @table:config object=AcpOpContract module=op_contract_table
pub const ACP_OP_CONTRACT_TABLE: &[AcpOpContractRow] = &[
    acp_op("initialize", true, "acp_readonly_handshake", &[]),
    acp_op(
        "session/new",
        true,
        "acp_session_scope",
        &[opt("sessionId", Str, ""), opt("agentKey", Str, "")],
    ),
    acp_op(
        "session/load",
        true,
        "acp_session_scope",
        &[opt("sessionId", Str, ""), opt("agentKey", Str, "")],
    ),
    acp_op(
        "session/prompt",
        false,
        "explicit_only_target_gate",
        &[
            opt("sessionId", Str, ""),
            opt("agentKey", Str, ""),
            opt("taskId", Str, ""),
            opt("providerId", Str, ""),
        ],
    ),
    acp_op(
        "session/cancel",
        false,
        "acp_session_scope",
        &[
            opt("sessionId", Str, ""),
            opt("agentKey", Str, ""),
            opt("reason", Str, ""),
        ],
    ),
    acp_op(
        "session/permission_response",
        false,
        "external_channel_approval_gate",
        &[
            req("taskId", Str, ""),
            opt("decision", Str, ""),
            opt("optionId", Str, ""),
            opt("actor", Str, ""),
            opt("note", Str, ""),
        ],
    ),
    acp_op(
        "ha/approval.resolve",
        false,
        "external_channel_approval_gate",
        &[
            req("taskId", Str, ""),
            opt("decision", Str, ""),
            opt("optionId", Str, ""),
            opt("actor", Str, ""),
            opt("note", Str, ""),
        ],
    ),
    acp_op("ha/meta", true, "acp_readonly_meta", &[]),
    acp_op("ha/cluster.status", true, "acp_readonly_cluster", &[]),
    acp_op(
        "ha/tasks.list",
        true,
        "acp_readonly_query",
        &[opt("projectId", Str, "")],
    ),
];

// @table:protocols object=HttpUiOpContract module=op_contract_table protocol=http_ui dir=route
pub const HTTP_UI_OP_CONTRACT_TABLE: &[HttpUiOpContractRow] = &[
    http_op("task.stop", "live_task_only", &[opt("reason", Str, "")]),
    http_op("task.resume", "paused_or_resumable_only", &[]),
    http_op("task.reopen", "terminal_task_only", &[]),
    http_op(
        "task.close",
        "actor_required",
        &[
            req("actor", Str, ""),
            opt("outcome", Str, ""),
            opt("note", Str, ""),
            opt("deliveryOutcome", Str, ""),
        ],
    ),
    http_op("task.archive", "closed_or_terminal_only", &[]),
    http_op("task.unarchive", "archived_task_only", &[]),
    http_op("task.remove", "human_ui_only", &[]),
    http_op(
        "task.inspect_stall",
        "target_required",
        &[req("target", Str, "")],
    ),
    http_op("task.audit", "human_ui_only", &[opt("focus", Str, "")]),
    http_op(
        "task.batch_review",
        "human_ui_only",
        &[opt("taskIds", StrArray, ""), opt("focus", Str, "")],
    ),
    http_op(
        "task.audit_rework",
        "human_ui_only",
        &[opt("note", Str, "")],
    ),
    http_op(
        "task.switch_model",
        "human_ui_only",
        &[
            opt("providerId", Str, ""),
            opt("model", Str, ""),
            opt("reason", Str, ""),
            opt("resume", Bool, ""),
        ],
    ),
    http_op(
        "task.approve",
        "human_channel_only",
        &[
            opt("decision", Str, ""),
            opt("actor", Str, ""),
            opt("note", Str, ""),
        ],
    ),
    http_op("task.approval_audit", "human_ui_only", &[]),
    http_op(
        "task.checkpoint_edit",
        "ckpt_id_required",
        &[
            req("ckptId", Str, ""),
            opt("title", Str, ""),
            opt("summary", Str, ""),
            opt("detail", Str, ""),
        ],
    ),
    http_op(
        "task.checkpoint_remove",
        "ckpt_id_required",
        &[req("ckptId", Str, "")],
    ),
    http_op("ticket.triage", "ticket_fsm_gate", &[opt("note", Str, "")]),
    http_op(
        "ticket.update",
        "ticket_fsm_gate",
        &[
            opt("status", Str, ""),
            opt("linkedTaskId", Str, ""),
            opt("note", Str, ""),
        ],
    ),
    http_op(
        "ticket.resolve",
        "ticket_fsm_gate",
        &[
            opt("resolution", Str, ""),
            opt("summary", Str, ""),
            opt("deliveryOutcome", Str, ""),
        ],
    ),
    http_op(
        "ticket.reject",
        "ticket_fsm_gate",
        &[
            opt("reason", Str, ""),
            opt("resolution", Str, ""),
            opt("summary", Str, ""),
        ],
    ),
    http_op("ticket.audit", "human_ui_only", &[opt("focus", Str, "")]),
    http_op(
        "bug.reopen",
        "reason_required",
        &[
            req("reason", Str, ""),
            opt("evidence", Str, ""),
            opt("source", Str, ""),
        ],
    ),
    http_op("bug.review", "human_ui_only", &[opt("focus", Str, "")]),
    http_op(
        "bug.dispatch_ticket",
        "human_ui_only",
        &[opt("actor", Str, "")],
    ),
    http_op(
        "bug.dispatch_batch",
        "human_ui_only",
        &[
            opt("bugIds", StrArray, ""),
            opt("bugId", Str, ""),
            opt("actor", Str, ""),
        ],
    ),
    http_op(
        "bug.update",
        "status_valid_only",
        &[
            opt("status", Str, ""),
            opt("note", Str, ""),
            opt("evidence", Str, ""),
            opt("resolution", Str, ""),
            opt("linkedTicketId", Str, ""),
        ],
    ),
    http_op("design.create", "human_ui_only", &[]),
    http_op("design.stop", "design_fsm_gate", &[]),
    http_op("design.finalize", "design_fsm_gate", &[]),
    http_op(
        "design.continue",
        "design_fsm_gate",
        &[opt("extraRounds", Int, ""), opt("guidance", Str, "")],
    ),
    http_op(
        "design.interject",
        "design_fsm_gate",
        &[opt("content", Str, "")],
    ),
    http_op("design.delete", "design_fsm_gate", &[]),
    http_op(
        "design.deliver_bug",
        "kind_required",
        &[req("kind", Str, ""), opt("severity", Str, "")],
    ),
    http_op(
        "design.update_participants",
        "non_running_design_only",
        &[req("participants", ObjArray(DESIGN_PARTICIPANT_PARAMS), "")],
    ),
    http_op("memory.approve", "human_only_law", &[]),
    http_op("memory.remove", "human_only_law", &[]),
    http_op(
        "memory.revise",
        "human_only_law",
        &[opt("comment", Str, "")],
    ),
    http_op(
        "memory.review",
        "human_only_law",
        &[opt("autoReject", Bool, "")],
    ),
    http_op(
        "memory.reconcile_run",
        "human_only_law",
        &[opt("projectId", Str, "")],
    ),
    http_op(
        "memory_conflict.resolve",
        "human_only_law",
        &[opt("action", Str, ""), opt("note", Str, "")],
    ),
    http_op(
        "approval_inbox.resolve",
        "human_channel_only",
        &[opt("actor", Str, ""), opt("items", ObjArray(APPROVAL_INBOX_RESOLVE_ITEM_PARAMS), "")],
    ),
    http_op("patrol.create", "human_ui_only", &[]),
    http_op("patrol.update", "human_ui_only", &[]),
    http_op("patrol.trigger", "patrol_fsm_gate", &[]),
    http_op("patrol.delete", "human_ui_only", &[]),
    http_op("project.review", "human_ui_only", &[opt("focus", Str, "")]),
    http_op(
        "project.audit_dead_upstream",
        "human_ui_only",
        &[opt("taskIds", StrArray, ""), opt("focus", Str, "")],
    ),
    http_op(
        "project.swarm_post",
        "human_ui_only",
        &[
            opt("rootTaskId", Str, ""),
            req("text", Str, ""),
            opt("mentions", StrArray, ""),
        ],
    ),
    http_op("project.pause", "human_ui_only", &[opt("paused", Bool, "")]),
    http_op("agent.pause", "human_ui_only", &[opt("paused", Bool, "")]),
    http_op(
        "agent.runtime",
        "human_ui_only",
        &[opt("live", Bool, ""), opt("action", Str, "")],
    ),
    http_op("agent.add_path", "path_required", &[req("path", Str, "")]),
    http_op(
        "agent.remove_path",
        "path_required",
        &[req("path", Str, "")],
    ),
    http_op(
        "agent.session_remove",
        "human_ui_only",
        &[opt("seq", Int, "")],
    ),
    http_op(
        "agent.session_fork",
        "human_ui_only",
        &[opt("seq", Int, "")],
    ),
    http_op(
        "agent.session_rerun",
        "human_ui_only",
        &[
            opt("seq", Int, ""),
            opt("input", Str, ""),
            opt("providerId", Str, ""),
            opt("images", ObjArray(IMAGE_ATTACHMENT_PARAMS), ""),
        ],
    ),
    http_op("agent.add_board", "human_ui_only", &[opt("item", Str, "")]),
    http_op(
        "agent.add_ticket",
        "human_ui_only",
        &[
            opt("title", Str, ""),
            opt("ticket", Str, ""),
            opt("description", Str, ""),
            opt("kind", Str, ""),
            opt("bugIds", StrArray, ""),
            opt("assigneeAgentKey", Str, ""),
        ],
    ),
    http_op(
        "agent.comm",
        "to_agent_required",
        &[
            req("toAgentKey", Str, ""),
            opt("subject", Str, ""),
            opt("body", Str, ""),
        ],
    ),
    http_op("chat_queue.steer", "queued_prompt_only", &[]),
    http_op(
        "chat_queue.edit",
        "queued_prompt_only",
        &[opt("text", Str, "")],
    ),
    http_op("chat_queue.delete", "queued_prompt_only", &[]),
    http_op(
        "chat_queue.merge",
        "queued_prompt_only",
        &[
            opt("agentKey", Str, ""),
            opt("ids", StrArray, ""),
            opt("text", Str, ""),
        ],
    ),
    http_op(
        "node.update_nickname",
        "human_ui_only",
        &[opt("nickname", Str, "")],
    ),
    http_op(
        "vault.save",
        "human_only_law",
        &[
            opt("label", Str, ""),
            opt("username", Str, ""),
            opt("sudoPassword", Str, ""),
            opt("sshPassword", Str, ""),
        ],
    ),
    http_op("vault.delete", "human_only_law", &[]),
    http_op(
        "daemon.permission_activate",
        "human_ui_only",
        &[opt("id", Str, "")],
    ),
    http_op("daemon.permissions_complete", "human_ui_only", &[]),
    http_op("daemon.restart", "human_ui_only", &[]),
    http_op("cluster.promote", "human_ui_only", &[]),
    http_op("qqbot.qr_start", "human_ui_only", &[]),
    http_op("qqbot.qr_cancel", "human_ui_only", &[]),
    http_op("qqbot.pair_code", "human_ui_only", &[]),
    http_op("qqbot.gateway_start", "human_ui_only", &[]),
    http_op("qqbot.gateway_stop", "human_ui_only", &[]),
    http_op(
        "qqbot.select_bot",
        "human_ui_only",
        &[opt("appId", Str, "")],
    ),
    http_op(
        "qqbot.remove_bot",
        "human_ui_only",
        &[opt("appId", Str, "")],
    ),
    http_op("provider.delete", "human_ui_only", &[]),
    http_op("provider.discover_models", "human_ui_only", &[]),
    http_op("provider.probe", "human_ui_only", &[]),
    http_op(
        "provider.health_probe",
        "human_ui_only",
        &[opt("providerId", Str, "")],
    ),
    http_op("provider.oauth_start", "human_ui_only", &[]),
    http_op("provider.oauth_import_local", "human_ui_only", &[]),
    http_op("provider.oauth_disconnect", "human_ui_only", &[]),
    http_op(
        "stats.add_cache_pattern",
        "human_ui_only",
        &[
            opt("scope", Str, ""),
            opt("targetKey", Str, ""),
            opt("reason", Str, ""),
        ],
    ),
    http_op("stats.remove_cache_pattern", "human_ui_only", &[]),
    http_op("runtime.set_mode", "human_ui_only", &[req("mode", Str, "")]),
    http_op("runtime.set_busy_input_mode", "human_ui_only", &[req("mode", Str, "")]),
    http_op("runtime.set_memory_audit_trigger_mode", "human_ui_only", &[req("mode", Str, "")]),
    http_op(
        "runtime.resolve_startup_gate",
        "human_ui_only",
        &[opt("allowInference", Bool, "")],
    ),
    http_op(
        "runtime.stop_all",
        "human_ui_only",
        &[opt("reason", Str, "")],
    ),
    http_op("runtime.resume_all", "human_ui_only", &[]),
    http_op(
        "runtime.stop_agent",
        "human_ui_only",
        &[opt("agentKey", Str, ""), opt("reason", Str, "")],
    ),
    http_op(
        "runtime.stop_intake",
        "human_ui_only",
        &[opt("requestId", Str, ""), opt("reason", Str, "")],
    ),
    http_op(
        "config.set_playground",
        "human_ui_only",
        &[opt("playgroundDir", Str, "")],
    ),
    http_op(
        "fs.open",
        "human_ui_only",
        &[opt("path", Str, ""), opt("cwd", Str, ""), opt("reveal", Bool, "")],
    ),
    http_op(
        "zterm.login",
        "human_ui_only",
        &[
            opt("relayBaseUrl", Str, ""),
            opt("username", Str, ""),
            opt("password", Str, ""),
        ],
    ),
    http_op("zterm.logout", "human_ui_only", &[]),
    http_op("daemon.apply_update_restart", "human_ui_only", &[]),
    http_op("provider.upsert", "human_ui_only", &[]),
    http_op("provider.set_defaults", "human_ui_only", &[]),
    http_op(
        "workspace.create",
        "cwd_required",
        &[
            opt("name", Str, ""),
            req("cwd", Str, ""),
            opt("machineId", Str, ""),
            opt("machineName", Str, ""),
            opt("workspaceId", Str, ""),
            opt("projectId", Str, ""),
            opt("projectName", Str, ""),
            opt("createIfMissing", Bool, ""),
        ],
    ),
    http_op(
        "workspace.update",
        "human_ui_only",
        &[opt("name", Str, ""), opt("cwd", Str, "")],
    ),
    http_op("workspace.delete", "human_ui_only", &[]),
    http_op(
        "workspace.create_project",
        "human_ui_only",
        &[opt("name", Str, "")],
    ),
    http_op(
        "project.update",
        "human_ui_only",
        &[
            opt("name", Str, ""),
            opt("cwd", Str, ""),
            opt("highConcurrency", Bool, ""),
            opt("maxConcurrency", Int, ""),
            opt("autoAuditEnabled", Bool, ""),
            opt("autoAuditBugThreshold", Int, ""),
            opt("autoDispatchBugsEnabled", Bool, ""),
            opt("autoDispatchIdleThreshold", Int, ""),
            opt("autoDispatchCooldownSecs", Int, ""),
        ],
    ),
    http_op("project.delete", "human_ui_only", &[]),
    http_op(
        "bug.create",
        "human_ui_only",
        &[
            opt("projectId", Str, ""),
            opt("kind", Str, ""),
            opt("title", Str, ""),
            opt("description", Str, ""),
            opt("severity", Str, ""),
            opt("source", Str, ""),
            opt("tags", StrArray, ""),
            opt("evidence", StrArray, ""),
        ],
    ),
    http_op("memory.flush_rejection_reflection", "human_only_law", &[]),
    http_op(
        "qqbot.send",
        "human_ui_only",
        &[
            opt("text", Str, ""),
            opt("imagePath", Str, ""),
            opt("filePath", Str, ""),
            opt("fileName", Str, ""),
        ],
    ),
    http_op("system.set_power_mode", "human_ui_only", &[]),
    http_op(
        "system.upload_inbound_file",
        "human_ui_only",
        &[
            req("fileName", Str, ""),
            opt("mimeType", Str, ""),
            req("dataBase64", Str, ""),
        ],
    ),
];

/// Resolves an operation contract row by canonical `name` OR any registered legacy `aliases`.
pub fn lookup_op_contract(name: &str) -> Option<&'static OpContractRow> {
    select_op_contract(OPERATION_CONTRACT_TABLE, name)
        .expect("OPERATION_CONTRACT_TABLE must not contain ambiguous contract keys")
}

fn select_op_contract<'a>(
    rows: &'a [OpContractRow],
    name: &str,
) -> Result<Option<&'a OpContractRow>, &'static str> {
    appsdk_table_engine::find_rule(rows, |r| r.name == name || r.aliases.contains(&name))
}

pub fn lookup_http_ui_op_contract(route: &str) -> Option<&'static HttpUiOpContractRow> {
    select_http_ui_op_contract(HTTP_UI_OP_CONTRACT_TABLE, route)
}

fn select_http_ui_op_contract<'a>(
    rows: &'a [HttpUiOpContractRow],
    route: &str,
) -> Option<&'a HttpUiOpContractRow> {
    select(rows, |r| r.route == route)
}

pub fn lookup_acp_op_contract(method: &str) -> Option<&'static AcpOpContractRow> {
    select_acp_op_contract(ACP_OP_CONTRACT_TABLE, method)
}

fn select_acp_op_contract<'a>(
    rows: &'a [AcpOpContractRow],
    method: &str,
) -> Option<&'a AcpOpContractRow> {
    select(rows, |r| r.method == method)
}

pub fn should_tool_end_turn(name: &str, target_is_self: bool) -> bool {
    match lookup_op_contract(name).map(|r| r.turn_exit) {
        Some(TurnExitMode::EndTurnAlways) => true,
        Some(TurnExitMode::EndTurnWhenSelfTask) => target_is_self,
        _ => false,
    }
}

#[cfg(test)]
mod routecodex_selection_tests {
    use super::*;

    #[test]
    fn ambiguous_operation_contract_match_is_rejected() {
        let row = OPERATION_CONTRACT_TABLE[0];
        let duplicate_rows = [row, row];

        assert!(matches!(
            select_op_contract(&duplicate_rows, row.name),
            Err("TABLE_RULE_AMBIGUOUS")
        ));
        assert!(matches!(
            select_op_contract(&[row], "__missing_op__"),
            Ok(None)
        ));
    }
}
