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
    AnyObj,
    Obj(&'static [ParamSpec]),
    ObjArray(&'static [ParamSpec]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolGroupId {
    Core,
    Workspace,
    Code,
    Swarm,
    Task,
    Approval,
    BugTicket,
    Checkpoint,
    Patrol,
    Edge,
    Admin,
    Memory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolGroupRow {
    pub id: ToolGroupId,
    pub code: &'static str,
    pub summary: &'static str,
}

// @table:config object=ToolGroup module=op_contract_table
pub const TOOL_GROUP_TABLE: &[ToolGroupRow] = &[
    ToolGroupRow { id: ToolGroupId::Core, code: "core", summary: "Always-on tools & help/call bridge" },
    ToolGroupRow { id: ToolGroupId::Workspace, code: "workspace", summary: "Files, images, shell, async jobs" },
    ToolGroupRow { id: ToolGroupId::Code, code: "code", summary: "In-process code search & AST tracing" },
    ToolGroupRow { id: ToolGroupId::Swarm, code: "swarm", summary: "Spawn, message, board, model switch" },
    ToolGroupRow { id: ToolGroupId::Task, code: "task", summary: "Task title, accept/reject, close, plan" },
    ToolGroupRow { id: ToolGroupId::Approval, code: "approval", summary: "Ask user/agent, approvals, inbox" },
    ToolGroupRow { id: ToolGroupId::BugTicket, code: "ledger", summary: "Bug/Feature & collaboration tickets" },
    ToolGroupRow { id: ToolGroupId::Checkpoint, code: "checkpoint", summary: "Save, load, tree, search, prune" },
    ToolGroupRow { id: ToolGroupId::Patrol, code: "patrol", summary: "Timers & periodic global patrol jobs" },
    ToolGroupRow { id: ToolGroupId::Edge, code: "edge", summary: "Remote ZTerm exec, mobile deliver/hub/sync, OTA, browser, vault" },
    ToolGroupRow { id: ToolGroupId::Admin, code: "admin", summary: "Workspace registration, policy, QQ bot" },
    ToolGroupRow { id: ToolGroupId::Memory, code: "memory", summary: "Stream & curated memory proposals" },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleToolSurfaceBudgetRow {
    pub name: &'static str,
    pub mask: RoleSurfaceMask,
    pub max_l1_tokens: usize,
}

// @table:config object=RoleToolSurfaceBudget module=op_contract_table
pub const ROLE_TOOL_SURFACE_BUDGET_TABLE: &[RoleToolSurfaceBudgetRow] = &[
    RoleToolSurfaceBudgetRow { name: "CEO", mask: RoleSurfaceMask::CEO, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "EXPLICIT", mask: RoleSurfaceMask::EXPLICIT, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "PATROL", mask: RoleSurfaceMask::PATROL, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "IMPLICIT", mask: RoleSurfaceMask::IMPLICIT, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "MEMORY", mask: RoleSurfaceMask::MEMORY, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "AUDITOR", mask: RoleSurfaceMask::AUDITOR, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "SUB_REVIEWER", mask: RoleSurfaceMask::SUB_REVIEWER, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "SUB_AUDITOR", mask: RoleSurfaceMask::SUB_AUDITOR, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "SUB_WORKER", mask: RoleSurfaceMask::SUB_WORKER, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "DESIGN_AUTHOR", mask: RoleSurfaceMask::DESIGN_AUTHOR, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "DESIGN_READONLY", mask: RoleSurfaceMask::DESIGN_READONLY, max_l1_tokens: 2_000 },
];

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
    pub hot_roles: RoleSurfaceMask,
    pub group: ToolGroupId,
    pub permission: PermissionMeta,
    pub description: &'static str,
    pub l2_guide: &'static str,
    pub params: &'static [ParamSpec],
}

impl OpContractRow {
    pub const fn with_group(mut self, group: ToolGroupId) -> Self {
        self.group = group;
        self
    }

    pub const fn with_hot(mut self, hot_roles: RoleSurfaceMask) -> Self {
        self.hot_roles = hot_roles;
        self
    }

    pub const fn with_l2(mut self, l2_guide: &'static str) -> Self {
        self.l2_guide = l2_guide;
        self
    }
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
        hot_roles: RoleSurfaceMask::NONE,
        group: ToolGroupId::Core,
        permission,
        description,
        l2_guide: "",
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
    AnyObj, Bool, BoolMap, Int, IntArray, Num, Obj, ObjArray, Str, StrArray, StrEnum, StrMap,
};
use RoleSurfaceMask as R;
use ToolGroupId as G;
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
    opt("role", StrEnum(SWARM_ROLES), "Implicit Leader assigns 'worker' (Reader/Author), 'reviewer', or 'auditor'. Explicit omits role."),
    opt("subagentRole", StrEnum(SWARM_ROLES), "Alias for role."),
    opt_for("taskKind", StrEnum(TASK_KINDS), "Top-level Explicit -> Implicit classification: simple/fast/search/discussion (no archive) or bug/debug/feature/dev/work (needs open Bug/Feature).", R::MGR_PATROL),
    opt("deliveryMode", StrEnum(DELIVERY_MODES), "Dispatch mode: parallel (default), queue, or steer."),
    opt("targetTaskId", Str, "Target running taskId when deliveryMode='steer'."),
    opt("afterTaskId", Str, "Optional predecessor taskId when deliveryMode='queue'."),
    opt_for("toAgentKey", Str, "Target agent key (e.g. '<projectId>:explicit' for cross-project delegation).", R::MGR_PATROL),
    opt_for("leaderAgentKey", Str, "Optional Implicit Leader agent key override.", R::MGR_PATROL),
    opt_for("parentTaskId", Str, "Optional explicit parent taskId override.", R::IMPLICIT),
    opt("dependsOn", StrArray, "Settled/completed upstream task IDs gating start."),
    opt_for("dependencyRequirements", StrMap, "Optional taskId -> submitted|accepted|verified map for dependsOn edges.", R::IMPLICIT),
    opt_for("requiresManagerAcceptance", Bool, "When true, request Manager task.accept/task.reject decision on submission.", R::IMPLICIT),
    opt("writeScope", StrArray, "Optional suggested file, directory, or git worktree paths."),
    opt("workspaceCwd", Str, "Share one Git worktree across the delivery."),
    opt_for("ticketId", Str, "Optional existing Ticket ID to bind/reuse.", R::MGR_PATROL),
    opt("bugIds", StrArray, "Optional BUG-... / FEAT-... IDs for ledger tracking (auto-inherited from parent if omitted)."),
    opt("providerId", Str, "Optional alternative providerId override."),
    opt_for("forkFromTaskId", Str, "Same-project source reference only; read evidence via swarm.read(includeTranscript=false).", R::IMPLICIT),
    opt_for("shards", ObjArray(SWARM_SHARD_PARAMS), "Preferred for parallel fan-out: spawn sibling tasks in parallel under the same role and parent.", R::IMPLICIT),
];

// @table:config object=OperationContract module=op_contract_table
pub const OPERATION_CONTRACT_TABLE: &[OpContractRow] = &[
    // 0. Layer-1 / Layer-2 Meta-Tool Bridge (2)
    kr_ro("tool.help", R::ALL, perm("all_agents", "readonly_query", SRC),
        "Load schemas, parameter docs, examples for any hot/cold tool.",
        &[opt("group", Str, "Group code or 'all'."), opt("names", StrArray, "Specific tool names to inspect.")])
        .with_group(G::Core).with_hot(R::ALL)
        .with_l2("Example: tool.help(group=\"ledger\") or tool.help(names=[\"patrol.create\", \"turn.end\"])."),
    kr_mut("tool.call", R::ALL, perm("all_agents", "meta_tool_unwrap", SRC),
        "Invoke any authorized Layer-2 cold tool by name with JSON arguments.",
        &[req("name", Str, "Target authorized tool name."), opt("arguments", AnyObj, "JSON arguments object for the target tool.")])
        .with_group(G::Core).with_hot(R::ALL)
        .with_l2("Example: tool.call(name=\"bug.search\", arguments={\"query\":\"login\"}). Subject to identical role, sandbox, and busy-gate permissions."),

    // 1. Workspace & Code Intelligence Operators (10)
    ws_ro("read_file", R::ALL, perm("all_agents", "sandbox_read", SRC),
        "Read a text file in the workspace.",
        &[req("path", Str, ""), opt("purpose", Str, PURPOSE_DESC)])
        .with_group(G::Workspace).with_hot(R::ALL)
        .with_l2("Alias: file.read. Example: read_file(path=\"src/main.rs\")."),
    ws_ro("read_image", R::ALL, perm("all_agents", "sandbox_read", SRC),
        "Read local image (png/jpg/webp/gif) into next request.",
        &[req("path", Str, "Local image file path (absolute or relative to workspace)."), opt("purpose", Str, PURPOSE_DESC)])
        .with_group(G::Workspace).with_hot(R::ALL)
        .with_l2("Image bytes are sent ONLY in the next single model request; subsequent turns retain only a text placeholder. Re-call read_image if needed. Example: read_image(path=\"screenshots/home.png\")."),
    ws_mut("write_file", R::WORKSPACE_WRITERS, perm("exec_agents", "sandbox_write_scope", SRC),
        "Create or overwrite a workspace file.",
        &[req("path", Str, ""), req("content", Str, ""), opt("purpose", Str, PURPOSE_DESC)])
        .with_group(G::Workspace).with_hot(R::WORKSPACE_WRITERS)
        .with_l2("Alias: file.write. Example: write_file(path=\"docs/note.md\", content=\"...\")."),
    ws_mut("edit_file", R::WORKSPACE_WRITERS, perm("exec_agents", "sandbox_write_scope", SRC),
        "Replace an exact substring in a file.",
        &[req("path", Str, ""), req("oldText", Str, ""), req("newText", Str, ""), opt("purpose", Str, PURPOSE_DESC)])
        .with_group(G::Workspace).with_hot(R::WORKSPACE_WRITERS)
        .with_l2("Alias: file.edit. `oldText` must match exact existing text including whitespace."),
    ws_mut("exec_command", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "sandbox_and_safety_guard", SRC),
        "Run shell command (<=5s inline; >5s detaches to jobId).",
        &[req("command", Str, ""), opt("purpose", Str, PURPOSE_DESC), opt("timeoutMs", Int, "Total timeout override in ms (default 180000; managed 600000; max 3600000)."), opt("timeoutSecs", Int, "Total timeout override in seconds (default 180; managed 600; max 3600)."), opt("managed", Bool, "If true, detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "Interrupt wakeup policy: 'each' (default) or 'all'.")])
        .with_group(G::Workspace).with_hot(R::ALL_NON_DESIGN.without(R::MEMORY))
        .with_l2("Alias: shell. Commands >5s (or managed=true) losslessly auto-detach into ManagedExecJob and return jobId—immediately call turn.end(outcome=\"succeeded\") to sleep until interrupt delivery wakes you (never spin-poll exec.status in the same turn). Example: exec_command(command=\"cargo test -p ha-config\", managed=true, wakePolicy=\"each\")."),
    ws_ro("code.search", R::ALL, perm("all_agents", "readonly_code_intel", SRC),
        "Fast text & file search (.md, .toml, .json, logs, code).",
        &[req("query", Str, ""), opt("scope", Str, ""), opt("limit", Num, "")])
        .with_group(G::Code).with_hot(R::ALL)
        .with_l2("Example: code.search(query=\"OPERATION_CONTRACT_TABLE\", scope=\"crates/ha-config\", limit=20)."),
    ws_ro("code.symbols", R::ALL, perm("all_agents", "readonly_code_intel", SRC),
        "Symbol declarations, imports, and cross-file references.",
        &[opt("symbol", Str, ""), opt("scope", Str, ""), opt("language", Str, ""), opt("file", Str, ""), opt("limit", Num, "")])
        .with_group(G::Code).with_hot(R::NONE)
        .with_l2("Supports TS/JS, Rust, Python, C++. Example: code.symbols(symbol=\"TurnToolPolicy\", scope=\"crates\")."),
    ws_ro("code.calls", R::ALL, perm("all_agents", "readonly_code_intel", SRC),
        "Call-graph / DAG tracer returning known and unresolved edges.",
        &[req("entrySymbol", Str, ""), opt("entryFile", Str, ""), opt("direction", Str, ""), opt("maxDepth", Num, ""), opt("scope", Str, "")])
        .with_group(G::Code).with_hot(R::NONE)
        .with_l2("Example: code.calls(entrySymbol=\"resolve_turn_tool_policy\", direction=\"callers\", maxDepth=2)."),
    ws_ro("code.value_flow", R::ALL.without(R::MEMORY), perm("all_agents", "readonly_code_intel", SRC),
        "Value-flow tracer (write, mutate, param, return, read).",
        &[req("anchorSymbol", Str, ""), opt("anchorFile", Str, ""), opt("direction", Str, ""), opt("scope", Str, "")])
        .with_group(G::Code).with_hot(R::NONE)
        .with_l2("Example: code.value_flow(anchorSymbol=\"hot_roles\", direction=\"forward\", scope=\"crates\")."),
    ws_ro("code.query", R::ALL, perm("all_agents", "readonly_code_intel", SRC),
        "1-shot code lookup: declarations, refs, callers/callees, value-flow, text.",
        &[req("symbol", Str, ""), opt("scope", Str, ""), opt("file", Str, ""), opt("maxDepth", Num, ""), opt("limit", Num, "")])
        .with_group(G::Code).with_hot(R::IMPLICIT.or(R::SUB_WORKER).or(R::SUB_REVIEWER).or(R::AUDITOR).or(R::SUB_AUDITOR))
        .with_l2("Example: code.query(symbol=\"handle_kernel_tool\", scope=\"crates/ha-runtime\", maxDepth=2, limit=25)."),

    // 2. Unified Swarm Orchestration Primitives (7)
    kr_mut_alias("swarm.spawn", &["task.create"], R::ORCH, perm("ceo", "explicit_or_ceo_target_only", SRC),
        "Spawn task or subagents.",
        SWARM_SPAWN_PARAMS)
        .with_group(G::Swarm).with_hot(R::MGR.or(R::IMPLICIT))
        .with_l2("Alias: task.create. Explicit omits role to delegate to Implicit Leader. Implicit sets role='worker'|'reviewer'|'auditor' (prefer shards=[...] for parallel fan-out). Example: swarm.spawn(title=\"Fix parser\", directive=\"...\", taskKind=\"bug\", bugIds=[\"BUG-12\"])."),
    kr_mut_alias("swarm.send", &["comm.send"], R::CONSOLE_ALL, perm("all_agents", "explicit_coalesce_only", SRC),
        "Message or steer a task or agent.",
        &[opt("taskId", Str, "Target taskId to steer."), opt("toAgentKey", Str, "Target agent key."), opt("subject", Str, ""), opt("message", Str, "Message text."), opt("body", Str, "Alias for message."), opt("directive", Str, "Alias for message."), opt("deliveryMode", StrEnum(&["steer", "queue"]), "Delivery mode."), opt("deliveryEventId", Str, "Idempotent delivery ID."), opt("wake", Bool, "Wake recipient."), opt("autoFix", Bool, "")])
        .with_group(G::Swarm).with_hot(R::IMPLICIT)
        .with_l2("Alias: comm.send. Example: swarm.send(taskId=\"t-1\", message=\"Also check edge case\", deliveryMode=\"steer\")."),
    kr_ro_alias("swarm.list", &["scope.status", "board.read"], R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "List tasks, slots, board lanes, tickets/bugs, and approvals.",
        &[opt("projectId", Str, ""), opt("onlySubagents", Bool, "List direct child subagents only."), opt("includeTickets", Bool, "Include project tickets/bugs."), opt("includeHistory", Bool, "Include recent terminal tasks."), opt("limit", Num, "")])
        .with_group(G::Swarm).with_hot(R::MGR_PATROL.or(R::IMPLICIT).or(R::AUDITOR).or(R::SUB_AUDITOR))
        .with_l2("Aliases: scope.status, board.read. Example: swarm.list(onlySubagents=true, includeTickets=false)."),
    kr_ro_alias("swarm.read", &["task.inspect"], R::ALL_NON_DESIGN, perm("all_agents", "scoped_read", SRC),
        "Read task state, review receipt, or ticket record.",
        &[opt("taskId", Str, ""), opt("checkpointId", Str, ""), opt("indexId", Str, ""), opt("ticketId", Str, ""), opt("includeTranscript", Bool, "Include recent turn messages.")])
        .with_group(G::Swarm).with_hot(R::MGR.or(R::IMPLICIT).or(R::AUDITOR).or(R::SUB_AUDITOR))
        .with_l2("Alias: task.inspect. For checkpoint tree/history or saved live-turn traces, use checkpoint.tree / checkpoint.read."),
    kr_mut_alias("swarm.post", &["board.post"], R::ALL_NON_DESIGN, perm("all_agents", "explicit_coalesce_only", SRC),
        "Post timestamped message to Swarm Board with mentions.",
        &[req("text", Str, "Message text."), opt("kind", StrEnum(&["progress", "brief", "question", "handoff", "blocker", "note"]), "Message kind."), opt("mentions", StrArray, "Mentioned taskId or role targets.")])
        .with_group(G::Swarm).with_hot(R::NONE)
        .with_l2("Example: swarm.post(kind=\"progress\", text=\"@leader step 1 done\", mentions=[\"leader\"])."),
    kr_ro_alias("swarm.board", &["board.messages"], R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "Read shared Swarm Board stream and member roster.",
        &[opt("since", Int, "Board seq cursor."), opt("seqs", IntArray, "Exact seq numbers."), opt("limit", Num, "Max messages."), opt("includeRoster", Bool, "Include live member roster.")])
        .with_group(G::Swarm).with_hot(R::NONE)
        .with_l2("Example: swarm.board(since=0, limit=20, includeRoster=true)."),
    kr_mut("swarm.model", R::ORCH, perm("explicit", "non_closed_only", SRC),
        "Switch a non-running task's providerId / model.",
        &[req("taskId", Str, "Target taskId."), opt("providerId", Str, "New providerId."), opt("model", Str, "New model."), opt("reason", Str, "Reason."), opt("resume", Bool, "Resume immediately.")])
        .with_group(G::Swarm).with_hot(R::NONE)
        .with_l2("Example: swarm.model(taskId=\"t-1\", providerId=\"rcc\", model=\"gpt-5\", resume=true)."),

    // 3. Inbox & Task Lifecycle (12)
    kr_ro("inbox.list", R::ORCH.or(R::MEMORY), perm("all_agents", "readonly_query", SRC),
        "Read priority inbox details and item IDs on demand.",
        &[opt("category", StrEnum(&["resource", "approval", "task", "memory", "watchdog"]), ""), opt("includeDone", Bool, "")])
        .with_group(G::Approval).with_hot(R::NONE)
        .with_l2("Listing does not claim or complete items."),
    kr_mut_compat("inbox.claim", R::ORCH.or(R::MEMORY), perm("explicit", "inbox_fsm_claim", "crates/ha-operators/src/fsm/inbox_fsm_op.rs:20"),
        "Compat: kernel auto-claims presented queued inbox items.",
        &[req("ids", StrArray, "")])
        .with_group(G::Approval).with_hot(R::NONE),
    kr_mut_compat("inbox.complete", R::ORCH.or(R::MEMORY), perm("explicit", "inbox_fsm_complete", "crates/ha-operators/src/fsm/inbox_fsm_op.rs:20"),
        "Compat: kernel auto-completes handled inbox items on turn settle.",
        &[req("ids", StrArray, ""), opt("dismiss", Bool, "")])
        .with_group(G::Approval).with_hot(R::NONE),
    kr_ro_compat("session.list", R::MGR_PATROL.or(R::MEMORY).or(R::AUDITOR), perm("all_agents", "readonly_query", SRC),
        "Compat: swarm.list(includeHistory=true).",
        &[opt("projectId", Str, ""), opt("limit", Num, "")])
        .with_group(G::Swarm).with_hot(R::NONE),
    kr_ro_compat("ticket.list", R::CONSOLE_ALL.or(R::SUB_AUDITOR).or(R::SUB_WORKER), perm("all_agents", "readonly_query", SRC),
        "Compat: swarm.list(includeTickets=true).",
        &[opt("projectId", Str, "")])
        .with_group(G::BugTicket).with_hot(R::NONE),
    kr_ro("comm.inbox", R::CONSOLE_ALL, perm("all_agents", "readonly_query", SRC),
        "Read messages from other agents.",
        &[opt("includeRead", Bool, "Include read messages (default false).")])
        .with_group(G::Approval).with_hot(R::NONE),
    kr_exit_compat("task.handoff", EndTurnWhenSelfTask, R::MGR.or(R::IMPLICIT), perm("explicit", "owner_epoch_cas", SRC),
        "Compat: CAS ownerEpoch handoff.",
        &[opt("taskId", Str, ""), req("toOwner", Str, ""), req("stage", Str, ""), opt("reason", Str, ""), opt("note", Str, "")])
        .with_group(G::Task).with_hot(R::NONE),
    kr_mut_compat("task.resume", R::MGR.or(R::IMPLICIT), perm("explicit", "live_or_paused_only", "crates/ha-operators/src/fsm/task_fsm_op.rs:93"),
        "Compat: swarm.send.",
        &[req("taskId", Str, ""), opt("directive", Str, "")])
        .with_group(G::Task).with_hot(R::NONE),
    kr_mut_compat("task.update", R::ORCH, perm("explicit", "non_closed_only", "crates/ha-operators/src/fsm/task_fsm_op.rs:413"),
        "Compat: swarm.send / plan.update.",
        &[req("taskId", Str, ""), opt("title", Str, ""), opt("progressNote", Str, ""), opt("directive", Str, ""), opt("deliveryMode", StrEnum(&["steer", "queue"]), ""), opt("stage", Str, "")])
        .with_group(G::Task).with_hot(R::NONE),
    kr_mut("task.set_title", R::MGR, perm("explicit", "non_closed_only", "crates/ha-operators/src/fsm/task_fsm_op.rs:413"),
        "Set concise intent title (8-24 chars) on a new user request.",
        &[req("title", Str, "Concise plain-text title (8-24 chars)."), opt("taskId", Str, "Omit or \"\" for current root task."), opt("sessionTitle", Str, "Optional short workspace/session name.")])
        .with_group(G::Task).with_hot(R::MGR)
        .with_l2("Emit in your first tool batch on every new natural-language user request (parallel with read_file/swarm.list/ask.user/swarm.spawn/task.close). Never copy raw user text or markdown headings."),
    kr_mut("task.accept", R::MGR.or(R::IMPLICIT), perm_with_additional_actors("explicit", &["implicit"], "manager_current_delivery_only", "crates/ha-runtime/src/dispatch/task/mutate.rs"),
        "Accept the current submitted child task result (internal Manager decision).",
        &[req("taskId", Str, ""), opt("deliveryEventId", Str, "Submitted checkpoint ID (defaults to latest)."), opt("deliveryVersion", Num, "Submitted deliveryVersion (defaults to current).")])
        .with_group(G::Task).with_hot(R::IMPLICIT)
        .with_l2("Does not resolve a Bug or Ticket and does not create human approval or formal engineering verification."),
    kr_mut("task.reject", R::MGR.or(R::IMPLICIT), perm_with_additional_actors("explicit", &["implicit"], "manager_current_delivery_only", "crates/ha-runtime/src/dispatch/task/mutate.rs"),
        "Reject the current submitted task result and resume that task.",
        &[req("taskId", Str, "Task to decide."), opt("deliveryEventId", Str, "Submitted checkpoint ID (defaults to latest)."), opt("deliveryVersion", Num, "Submitted deliveryVersion (defaults to current)."), opt("reason", Str, "Required for a first rejection; may be omitted when idempotently replaying the same recorded rejection tuple.")])
        .with_group(G::Task).with_hot(R::IMPLICIT)
        .with_l2("A first decision requires a reason. Replaying the same deliveryEventId and deliveryVersion is idempotent; reason may be omitted on that replay. Replaying an old rejection does not resume a newer or terminal task."),

    // 4. Workspace, External Gateway, Policy & Formal Task Closure (4)
    kr_mut("qqbot.send", R::MGR_PATROL, perm("explicit", "configured_channel_only", SRC),
        "Send text, image, or file to paired QQ user.",
        &[opt("text", Str, "Text message or caption."), opt("imagePath", Str, "Local image path."), opt("filePath", Str, "Local file path."), opt("fileName", Str, "Display filename.")])
        .with_group(G::Admin).with_hot(R::NONE)
        .with_l2("Example: qqbot.send(text=\"Done\", imagePath=\"/path/to/shot.png\")."),
    kr_mut("workspace.create", R::CEO, perm("ceo", "explicit_project_registration", SRC),
        "Register new workspace, initial project, and Explicit Agent (CEO only).",
        &[opt("name", Str, "Workspace name."), req("cwd", Str, "Absolute directory path."), opt("projectName", Str, "Project name."), opt("createIfMissing", Bool, "Create directory if missing."), opt("machineId", Str, "ZTerm machine ID."), opt("machineName", Str, "Machine name.")])
        .with_group(G::Admin).with_hot(R::NONE)
        .with_l2("Example: workspace.create(name=\"demo\", cwd=\"/Volumes/extension/code/demo\", createIfMissing=true)."),
    kr_mut("policy.manage", R::MGR, perm("explicit", "explicit_or_ceo_policy", SRC),
        "Inspect or update permission policy and allowed paths.",
        &[req("action", StrEnum(&["inspect", "update_policy", "add_allowed_path", "remove_allowed_path"]), "Policy action."), opt("scope", StrEnum(&["global", "project"]), "Scope."), opt("projectId", Str, "Project ID."), opt("path", Str, "Filesystem path."), opt("roleSandboxUnrestricted", BoolMap, "Sandbox overrides."), opt("roleWriteScopeExtendsSandbox", BoolMap, "WriteScope extensions."), opt("approvalRouteOverrides", ObjArray(APPROVAL_ROUTE_OVERRIDE_PARAMS), "Approval routing overrides.")])
        .with_group(G::Admin).with_hot(R::NONE)
        .with_l2("Example: policy.manage(action=\"add_allowed_path\", scope=\"project\", projectId=\"proj-x\", path=\"/extra/dir\")."),
    kr_exit("task.close", EndTurnWhenSelfTask, R::MGR.or(R::AUDITOR).or(R::DESIGN_BOTH), perm("explicit", "no_live_subtasks", "crates/ha-operators/src/fsm/task_fsm_op.rs:297"),
        "Formally close completed task (ReviewReceipt enforced).",
        &[opt("taskId", Str, "Target taskId; omit or \"\" for own root session."), opt("outcome", Str, ""), opt("deliveryOutcome", StrEnum(DELIVERY_OUTCOMES), "Delivery outcome."), req("summary", Str, "Short internal 1-line checkpoint log (recorded in checkpoint history, not the user answer)."), opt_for("userReply", Str, "Required complete, self-contained final answer shown directly to the user when closing own succeeded Explicit/CEO task (forbidden on internal child tasks). Answer the user's exact request directly in plain language—concise by default, full scannable list/details whenever requested; never write phantom pointers like '详见正文' or internal meta-talk.", R::MGR)])
        .with_group(G::Task).with_hot(R::MGR.or(R::AUDITOR).or(R::DESIGN_BOTH))
        .with_l2("Closing your own root Explicit/CEO task (taskId=\"\") commits the terminal checkpoint, publishes the single user-visible Summary card (userReply), cascade-closes delivered children, and ends the turn immediately. Internal roles close without userReply."),

    // 5. Escalation & Single-Hop Approval (7)
    kr_mut_alias("user.reply", &["user.update"], R::MGR, perm("explicit", "same_channel_reply", SRC),
        "Live UI updates and rich artifacts for the user session (no turn end).",
        &[
            opt("message", Str, "Main prose or Markdown update shown directly in the user session."),
            opt("title", Str, "Optional card/section headline for this update or deliverable."),
            opt("focus", Str, "Short live status phrase refreshed immediately on the session status pill."),
            opt("kind", StrEnum(&["ack", "progress", "update", "deliverable", "summary"]), "Update kind."),
            opt("table", AnyObj, "Structured table `{ caption?: string, headers: string[], rows: string[][] }` rendered as a GFM table."),
            opt("htmlPath", Str, "Path to a static .html file on disk; rendered as an interactive HTML preview card (modal on desktop, native browser on mobile via remote /api/query/fs/raw)."),
            opt("markdownPath", Str, "Path to a .md file on disk; rendered inline inside the chat UI on both desktop and mobile."),
            opt("html", Str, "Inline HTML page/snippet rendered as an interactive HTML preview block."),
            opt("url", Str, "Optional reachable http/https preview URL (LAN/Tailscale/public only; loopback localhost/127.0.0.1/0.0.0.0 is rejected because remote/mobile users cannot reach it)."),
            opt("mermaid", Str, "Optional Mermaid diagram source rendered directly in the session."),
            opt("files", ObjArray(&[opt("label", Str, "Display label."), req("path", Str, "Deliverable file path.")]), "Deliverable files rendered as cross-platform file cards."),
            opt("images", StrArray, "Local image file paths rendered inline in the session."),
        ])
        .with_group(G::Approval).with_hot(R::MGR)
        .with_l2("Call user.reply (alias user.update) to push live progress and interactive artifacts (table, htmlPath, markdownPath, html, mermaid, files, images) straight into the chat UI for both desktop and remote/mobile users. Never run background http.server or emit localhost/127.0.0.1 URLs, and never finish silently without presenting what the user asked to see."),
    kr_mut_alias("user.present", &["present"], R::MGR, perm("explicit", "same_channel_reply", SRC),
        "First-class structured presentation tool (DSH-style): declare artifacts and rich content (`html_file`, `html`, `markdown_file`, `markdown`, `image`, `table`, `mermaid`, `file`, `link`) via `items` or `files` shorthand so the session UI renders each supported kind natively across desktop and mobile/remote clients. Validates local file existence and rejects loopback URLs.",
        &[
            opt("title", Str, "Optional headline for this presentation batch."),
            opt("message", Str, "Optional natural-language prose accompanying the presented items."),
            opt("focus", Str, "Short live status phrase refreshed immediately on the session status pill."),
            opt("items", ObjArray(&[
                opt("kind", StrEnum(&["html_file", "html", "markdown_file", "markdown", "image", "table", "mermaid", "file", "link"]), "Presentation kind (optional when inferred from path extension or payload fields)."),
                opt("title", Str, "Optional display title."),
                opt("label", Str, "Optional link/file label."),
                opt("description", Str, "Optional brief description shown under the card."),
                opt("caption", Str, "Optional caption for tables or images."),
                opt("path", Str, "Existing local file path for html_file, markdown_file, image, or file."),
                opt("html", Str, "Inline HTML markup for kind='html'."),
                opt("content", Str, "Inline Markdown body for kind='markdown'."),
                opt("code", Str, "Mermaid source code for kind='mermaid'."),
                opt("url", Str, "Reachable http/https URL for kind='link' or remote 'image' (no localhost/127.0.0.1)."),
                opt("table", AnyObj, "Structured table `{ caption?: string, headers: string[], rows: string[][] }` for kind='table'."),
            ]), "Structured presentation items rendered natively by the session UI capability table."),
            opt("files", ObjArray(&[
                req("path", Str, "Existing local file path."),
                opt("label", Str, "Optional display label."),
                opt("description", Str, "Optional brief description for the user."),
            ]), "DSH-style shorthand to present existing local files; kind is inferred automatically from extension."),
        ])
        .with_group(G::Approval).with_hot(R::MGR)
        .with_l2("Prefer user.present (alias present) whenever showing HTML pages, Markdown docs, images, tables, Mermaid diagrams, files, or reachable links to the user. Pass `files=[{path, description}]` or `items=[{kind, ...}]`; missing files and loopback URLs (localhost/127.0.0.1) are rejected explicitly."),
    kr_exit_ceo("ask.user", EndTurnAlways, R::MGR.or(R::AUDITOR), perm("explicit", "active_ceo_node_only", "crates/ha-operators/src/fsm/turn_tool_policy_op.rs:68"),
        "Ask user for spec_confirm/approval_blocker decision (ends turn).",
        &[opt("mode", StrEnum(&["approval_blocker", "spec_confirm"]), "'spec_confirm' or 'approval_blocker' (default)."), opt("specSummary", Str, "Required for spec_confirm."), opt("executionPlan", Str, "Required for spec_confirm."), opt("acceptanceCriteria", Str, "Required for spec_confirm."), opt("openQuestions", Str, "Optional for spec_confirm."), opt("recommended", Str, "Optional for spec_confirm."), opt("approvalItem", Str, "Required for approval_blocker."), opt("background", Str, "Required for approval_blocker."), opt("doneSoFar", Str, "Required for approval_blocker."), opt("blocker", Str, "Required for approval_blocker."), opt("whyHumanRequired", Str, "Required for approval_blocker."), opt("whyAgentCannotDo", Str, "Required for approval_blocker."), req("options", StrArray, "Actionable options."), opt("question", Str, "Summary headline question."), opt("multiSelect", Bool, "Multi-select flag.")])
        .with_group(G::Approval).with_hot(R::MGR.or(R::AUDITOR))
        .with_l2("mode='spec_confirm': fill specSummary, executionPlan, acceptanceCriteria, options (+ optional openQuestions/recommended). mode='approval_blocker' (default): fill approvalItem, background, doneSoFar, blocker, whyHumanRequired, whyAgentCannotDo, options. Never call on ordinary Q&A."),
    kr_exit("ask.agent", EndTurnAlways, R::ALL_NON_DESIGN.without(R::AUDITOR).without(R::SUB_AUDITOR), perm("implicit", "routes_to_creator_only", SRC),
        "Ask upstream issuer for clarification or decision.",
        &[req("question", Str, "Question text."), opt("options", StrArray, "Candidate options.")])
        .with_group(G::Approval).with_hot(R::NONE)
        .with_l2("Ends turn and routes strictly to creator_id. Example: ask.agent(question=\"Keep old API alias?\", options=[\"Keep\", \"Remove\"])."),
    kr_exit("permission.request", EndTurnAlways, R::IMPLICIT.or(R::SUB_WORKER), perm("implicit", "routes_to_explicit_or_human", SRC),
        "Escalate permission block to upstream issuer.",
        &[req("reason", Str, "Reason.")])
        .with_group(G::Approval).with_hot(R::NONE),
    kr_mut("approval.approve", R::MGR.or(R::IMPLICIT), perm("explicit", "human_channel_for_human_only", "crates/ha-operators/src/fsm/task_fsm_op.rs:341"),
        "Approve blocked or waiting child task.",
        &[req("taskId", Str, "Task ID."), opt("note", Str, "Note.")])
        .with_group(G::Approval).with_hot(R::NONE),
    kr_mut("approval.reject", R::MGR.or(R::IMPLICIT), perm("explicit", "preserves_contract_for_manager", "crates/ha-operators/src/fsm/task_fsm_op.rs:341"),
        "Reject child task approval and close task.",
        &[req("taskId", Str, "Task ID."), opt("note", Str, "Note.")])
        .with_group(G::Approval).with_hot(R::NONE),
    kr_mut("approval.escalate", R::MGR.or(R::IMPLICIT), perm("explicit", "requires_existing_approval", "crates/ha-operators/src/fsm/task_fsm_op.rs:341"),
        "Escalate pending approval to human decision.",
        &[req("taskId", Str, "Task ID."), opt("note", Str, "Note.")])
        .with_group(G::Approval).with_hot(R::NONE),

    // 6. Memory Curation (2)
    kr_mut("memory.commit_default", R::MEMORY.or(R::PATROL), perm("memory", "memory_root_only", SRC),
        "Commit factual observation or patrol delta into Layer-1 stream memory.",
        &[opt("projectId", Str, ""), req("title", Str, ""), req("content", Str, "")])
        .with_group(G::Memory).with_hot(R::MEMORY),
    kr_mut("memory.propose_approval", R::MEMORY, perm("memory", "human_approve_required", "crates/ha-operators/src/fsm/memory_approval_fsm_op.rs:27"),
        "Propose curated memory, conflict resolution, or Skill update for approval.",
        &[req("scope", StrEnum(&["user_preference", "global_memory", "project_memory", "erp_skill"]), ""), opt("projectId", Str, ""), opt("targetSkill", Str, "Required when scope='erp_skill'."), req("title", Str, ""), req("content", Str, ""), opt("conflict", Str, "")])
        .with_group(G::Memory).with_hot(R::MEMORY)
        .with_l2("Scopes: user_preference, global_memory, project_memory, erp_skill (requires targetSkill)."),

    // 7. Post-Hoc Bug & Ticket Ledger (8)
    kr_ro("bug.search", R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "Search local Bug & Feature ledger.",
        &[opt("projectId", Str, "Project ID."), opt("query", Str, "Search query."), opt("kind", StrEnum(BUG_KINDS), "Bug kind."), opt("includeClosed", Bool, "Include closed issues.")])
        .with_group(G::BugTicket).with_hot(R::NONE)
        .with_l2("Example: bug.search(query=\"auth\", kind=\"bug\", includeClosed=false)."),
    kr_mut("bug.create", R::ORCH, perm("explicit", "project_scoped", SRC),
        "Record a Bug or Feature in project ledger.",
        &[opt("projectId", Str, "Project ID."), req("kind", StrEnum(BUG_KINDS), "Bug or feature."), req("title", Str, "Title."), req("description", Str, "Description."), req("severity", StrEnum(&["p0", "p1", "p2", "p3"]), "Severity."), opt("source", StrEnum(BUG_SOURCES), "Source."), opt("tags", StrArray, "Tags."), opt("evidence", StrArray, "Evidence refs.")])
        .with_group(G::BugTicket).with_hot(R::NONE)
        .with_l2("Example: bug.create(kind=\"bug\", title=\"...\", description=\"...\", severity=\"p1\")."),
    kr_mut("bug.reopen", R::ORCH, perm("explicit", "clears_stale_resolution", "crates/ha-operators/src/fsm/bug_fsm_op.rs:28"),
        "Reopen resolved/closed Bug or Feature with new evidence.",
        &[req("bugId", Str, "Bug ID."), req("reason", Str, "Reason."), opt("evidence", Str, "Evidence."), opt("source", StrEnum(BUG_SOURCES), "Source.")])
        .with_group(G::BugTicket).with_hot(R::NONE),
    kr_mut("bug.update", R::ORCH, perm("explicit", "no_active_tickets_on_close", "crates/ha-operators/src/fsm/bug_fsm_op.rs:87"),
        "Update Bug/Feature status, resolution, or link ticket.",
        &[req("bugId", Str, "Bug ID."), opt("status", StrEnum(&["open", "in_progress", "reopened", "resolved", "closed"]), "Status."), opt("discard", Bool, "Discard flag."), opt("note", Str, "Note."), opt("evidence", Str, "Evidence."), opt("resolution", Str, "Resolution."), opt("linkedTicketId", Str, "Linked ticket ID.")])
        .with_group(G::BugTicket).with_hot(R::NONE),
    kr_mut("ticket.create", R::MGR_PATROL, perm("explicit", "project_scoped", SRC),
        "Create cross-principal collaboration Ticket.",
        &[opt("projectId", Str, "Project ID."), req("title", Str, "Title."), req("kind", StrEnum(TICKET_KINDS), "Ticket kind."), req("description", Str, "Description."), opt("bugIds", StrArray, "Required open bugIds."), opt("assigneeAgentKey", Str, "Assignee agent key.")])
        .with_group(G::BugTicket).with_hot(R::NONE),
    kr_mut("ticket.update", R::ORCH, perm("explicit", "ticket_holder_only", SRC),
        "Update ticket status, linkedTaskId, or append note.",
        &[req("ticketId", Str, "Ticket ID."), opt("status", StrEnum(&["open", "in_progress"]), "Status."), opt("linkedTaskId", Str, "Linked task ID."), opt("note", Str, "Note.")])
        .with_group(G::BugTicket).with_hot(R::NONE),
    kr_mut("ticket.resolve", R::MGR, perm("explicit", "ticket_resolve_guard", "crates/ha-operators/src/fsm/ticket_fsm_op.rs:181"),
        "Resolve ticket with summary and verified ReviewReceipt.",
        &[req("ticketId", Str, "Ticket ID."), req("summary", Str, "Structured summary."), opt("resolution", Str, "Alias for summary."), opt("deliveryOutcome", StrEnum(DELIVERY_OUTCOMES), "Delivery outcome.")])
        .with_group(G::BugTicket).with_hot(R::NONE),
    kr_mut("ticket.reject", R::MGR, perm("explicit", "active_ticket_only", "crates/ha-operators/src/fsm/ticket_fsm_op.rs:181"),
        "Return and reject ticket with mandatory reason.",
        &[req("ticketId", Str, "Ticket ID."), req("summary", Str, "Reason/summary."), opt("reason", Str, "Alias for summary.")])
        .with_group(G::BugTicket).with_hot(R::NONE),

    // 8. Patrol, Timers, Plan & Checkpoint Management (19)
    kr_mut("timer.schedule", R::ORCH, perm("all_agents", "bounded_timer", SRC),
        "Schedule one-shot or recurring project timer (or list/cancel).",
        &[opt("action", StrEnum(&["schedule", "list", "cancel"]), "'schedule' (default), 'list', or 'cancel'."), opt("timerId", Str, "Required when action='cancel'."), opt("scheduleKind", StrEnum(&["once", "interval", "daily"]), "'once', 'interval', or 'daily'."), opt("recurring", Bool, "True for recurring project timer."), opt("delaySecs", Int, "One-shot wakeup seconds (5..86400, default 180)."), opt("intervalMinutes", Int, "Interval minutes (1..43200)."), opt("timeOfDay", Str, "Daily HH:MM."), opt("weekdays", IntArray, "ISO weekdays 1=Mon..7=Sun."), opt("timezone", Str, "IANA timezone (default 'Asia/Shanghai')."), opt("title", Str, "Optional short title."), opt("reason", Str, "Action/condition when woken."), opt("taskId", Str, "Target taskId for one-shot wakeup."), opt("projectId", Str, "Optional projectId scope."), opt("deliverToAgentKey", Str, "Target agent key for recurring wakeup.")])
        .with_group(G::Patrol).with_hot(R::NONE)
        .with_l2("MANDATORY for waits >120s instead of shell sleep. Single-project periodic tasks MUST use timer.schedule (not Patrol). Example: timer.schedule(scheduleKind=\"once\", delaySecs=180, reason=\"Check deploy\")."),
    kr_ro("exec.status", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "scoped_read", SRC),
        "Snapshot detached async shell/remote exec jobs (next turn only).",
        &[opt("jobId", Str, "Optional jobId; omit to list all."), opt("tailLines", Int, "Trailing log lines (default 40, max 200).")])
        .with_group(G::Workspace).with_hot(R::NONE)
        .with_l2("Same-turn spin-polling on a Running job is rejected; call turn.end to wait for interrupt wakeup."),
    kr_mut("exec.cancel", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "live_task_only", SRC),
        "Cancel a running async shell/remote exec job.",
        &[req("jobId", Str, "Managed exec jobId."), opt("reason", Str, "Cancellation reason.")])
        .with_group(G::Workspace).with_hot(R::NONE),
    kr_ro("patrol.status", R::MGR_PATROL, perm("explicit", "readonly_query", SRC),
        "Inspect active patrol subscriptions and framework anomalies.", &[])
        .with_group(G::Patrol).with_hot(R::PATROL),
    kr_mut("patrol.subscribe", R::MGR, perm("explicit", "project_scoped", SRC),
        "Subscribe to periodic patrol reports for dispatched tasks.",
        &[opt("intervalSecs", Int, "Check interval (15..3600, default 120)."), opt("taskIds", StrArray, ""), opt("reason", Str, "Reason.")])
        .with_group(G::Patrol).with_hot(R::NONE),
    kr_mut("patrol.unsubscribe", R::MGR, perm("explicit", "project_scoped", SRC),
        "Cancel an active patrol subscription.", &[req("subscriptionId", Str, "")])
        .with_group(G::Patrol).with_hot(R::NONE),
    kr_mut("patrol.create", R::CEO, perm("ceo", "global_singleton_patrol", SRC),
        "Create global persistent periodic Patrol Job (CEO only).",
        &[req("title", Str, "Job title."), req("description", Str, "Semantic summary."), req("checkPrompt", Str, "4-section inspection template."), req("scheduleKind", StrEnum(&["interval", "daily"]), "'interval' or 'daily'."), opt("intervalMinutes", Int, "1..43200 when scheduleKind='interval'."), opt("timeOfDay", Str, "HH:MM when scheduleKind='daily'."), opt("weekdays", IntArray, "ISO weekdays 1..7."), opt("timezone", Str, "Default 'Asia/Shanghai'."), opt("targetProjectIds", StrArray, "Empty sweeps all projects."), opt("scriptCommand", Str, "Track-1 zero-token check script ('builtin:host-cluster-health' or shell)."), opt("scriptTimeoutSecs", Int, "5..600, default 120."), opt("activeSweepEveryNRounds", Int, "Default 12."), opt("deliverToAgentKey", Str, "Target agent key."), opt("runnerAgentKey", Str, "Normalized to global:patrol."), opt("independentPatrolAgent", Bool, "Bind runner to global:patrol."), opt("projectId", Str, "Legacy target projectId."), opt("enabled", Bool, "Default true.")])
        .with_group(G::Patrol).with_hot(R::NONE)
        .with_l2("Global persistent patrol (`global:patrol`, CEO only; single-project schedules MUST use timer.schedule). Routine scriptCommand ticks run at 0 LLM tokens and wake global:patrol only on exit!=0 or status='alert'. Example: patrol.create(title=\"Host health\", description=\"...\", checkPrompt=\"...\", scheduleKind=\"interval\", intervalMinutes=30, scriptCommand=\"builtin:host-cluster-health\")."),
    kr_ro("patrol.list", R::MGR_PATROL, perm("explicit", "readonly_query", SRC),
        "List configured global persistent patrol jobs.", &[opt("projectId", Str, "")])
        .with_group(G::Patrol).with_hot(R::NONE),
    kr_mut("patrol.update", R::MGR_PATROL, perm("explicit", "project_scoped", SRC),
        "Update global patrol job config, script, delta state, or playbook.",
        &[req("jobId", Str, ""), opt("targetProjectIds", StrArray, "Target project IDs."), opt("title", Str, ""), opt("description", Str, ""), opt("checkPrompt", Str, ""), opt("scheduleKind", StrEnum(&["interval", "daily"]), ""), opt("intervalMinutes", Int, ""), opt("timeOfDay", Str, ""), opt("weekdays", IntArray, ""), opt("timezone", Str, ""), opt("scriptCommand", Str, "Zero-token check script (empty string clears)."), opt("scriptTimeoutSecs", Int, "5..600."), opt("activeSweepEveryNRounds", Int, "Active sweep cadence."), opt_for("reclassifyAs", StrEnum(&["project_timer", "global_patrol"]), "CEO legacy reclassification.", R::CEO), opt("deliverToAgentKey", Str, ""), opt("runnerAgentKey", Str, ""), opt("independentPatrolAgent", Bool, ""), opt("enabled", Bool, ""), opt("checkState", Obj(PATROL_CHECK_STATE_PARAMS), ""), opt("actionItems", ObjArray(PATROL_ACTION_ITEM_PARAMS), ""), opt("changed", Bool, "Whether real delta detected."), opt("deltaSummary", Str, "One-line delta summary."), opt("playbookContent", Str, "Updated rules & tips playbook Markdown.")])
        .with_group(G::Patrol).with_hot(R::PATROL)
        .with_l2("Supports updating scriptCommand, activeSweepEveryNRounds, targetProjectIds, checkPrompt, playbookContent, incremental delta (changed, deltaSummary, checkState, actionItems), and CEO reclassifyAs."),
    kr_mut("patrol.silence", R::MGR_PATROL, perm("explicit", "extend_only_min_300s", "crates/ha-operators/src/patrol_pool_op.rs:117"),
        "Extend silence/cooldown window for a noisy patrol source (min 300s).",
        &[opt("sourceId", Str, "Patrol event sourceId."), opt("jobId", Str, "Alias for sourceId."), opt("durationSecs", Int, "Minimum 300."), opt("reason", Str, "Reason.")])
        .with_group(G::Patrol).with_hot(R::NONE),
    kr_mut("patrol.delete", R::CEO, perm("ceo", "global_singleton_patrol", SRC),
        "Delete a persistent patrol job (CEO only).", &[req("jobId", Str, "")])
        .with_group(G::Patrol).with_hot(R::NONE),
    kr_mut("patrol.trigger", R::MGR_PATROL, perm("explicit", "patrol_fsm_gate", "crates/ha-operators/src/fsm/patrol_fsm_op.rs:31"),
        "Execute a configured patrol job once on demand.", &[req("jobId", Str, "")])
        .with_group(G::Patrol).with_hot(R::NONE),
    kr_mut("plan.update", R::ALL, perm("all_agents", "live_task_only", SRC),
        "Update live sub-step checklist and optional UI focus phrase.",
        &[opt("taskId", Str, ""), opt("focus", Str, "Short plain-language live status phrase."), req("steps", ObjArray(PLAN_STEP_PARAMS), "")])
        .with_group(G::Task).with_hot(R::NONE)
        .with_l2("Example: plan.update(focus=\"Running tests\", steps=[{\"title\":\"Verify\",\"status\":\"in_progress\"}])."),
    kr_ro("checkpoint.read", R::ALL_NON_DESIGN, perm("all_agents", "scoped_read", SRC),
        "Read saved checkpoints, abandoned branches, or live-turn traces.",
        &[opt("taskId", Str, "Defaults to current task."), opt("checkpointId", Str, "Target checkpointId."), opt("indexId", Str, "Optional indexId."), opt("includeTrace", Bool, "Include paginated trace entries."), opt("offset", Int, "Default 0."), opt("limit", Int, "Default 40, max 100.")])
        .with_group(G::Checkpoint).with_hot(R::NONE),
    kr_ro("checkpoint.tree", R::ALL_NON_DESIGN, perm("all_agents", "scoped_read", SRC),
        "Inspect checkpoint tree: spine, abandoned branches, and load budget.",
        &[opt("taskId", Str, "Defaults to current task.")])
        .with_group(G::Checkpoint).with_hot(R::NONE),
    kr_mut("checkpoint.save", R::EXEC_WRITERS, perm("explicit", "active_task_only", SRC),
        "Save verified reasoning milestone and compact live context.",
        &[req("title", Str, "Concise <= 50-char title."), req("conclusion", Str, "Verified conclusion to carry forward."), opt("verifiedFacts", StrArray, "Key evidence/paths/test outputs."), opt("nextGoal", Str, "Immediate next step.")])
        .with_group(G::Checkpoint).with_hot(R::SUB_WORKER)
        .with_l2("Captures workspace fingerprint, commits the live turn under activeCheckpointId, and resets live context cleanly."),
    kr_mut("checkpoint.load", R::EXEC_WRITERS, perm("explicit", "active_task_only", SRC),
        "Rewind reasoning spine to an earlier Active checkpoint.",
        &[req("checkpointId", Str, "Target Active checkpointId."), req("reason", Str, "Why current path is a dead end."), req("lessonLearned", Str, "Conclusion proved by abandoned branch."), opt("reclaimChildren", Bool, "Required true if branch has live child tasks.")])
        .with_group(G::Checkpoint).with_hot(R::NONE)
        .with_l2("Marks abandoned branch nodes with lessonLearned, stops/fences branch children when reclaimChildren=true, cancels own inflight jobs/timers, and injects workspace diff against saved fingerprint."),
    kr_ro("checkpoint.search", R::MGR, perm("explicit", "readonly_query", SRC),
        "Search and sort checkpoints by keyword or date.",
        &[opt("keyword", Str, ""), opt("before", Str, "ISO date prefix e.g. 2026-12-02"), opt("onDate", Str, "ISO date prefix e.g. 2026-12-01"), opt("sort", StrEnum(&["desc", "asc"]), "")])
        .with_group(G::Checkpoint).with_hot(R::NONE),
    kr_mut("checkpoint.edit", R::MGR, perm("explicit", "active_task_only", SRC),
        "Edit checkpoint title (<=50 chars), summary, or detail.",
        &[opt("taskId", Str, ""), req("checkpointId", Str, ""), opt("title", Str, ""), opt("summary", Str, ""), opt("detail", Str, "")])
        .with_group(G::Checkpoint).with_hot(R::NONE),
    kr_mut("checkpoint.prune", R::MGR, perm("explicit", "active_task_only", SRC),
        "Remove checkpoints by IDs, keyword, or date (dryRun=true first).",
        &[opt("checkpointIds", StrArray, ""), opt("keyword", Str, ""), opt("before", Str, ""), opt("onDate", Str, ""), opt("dryRun", Bool, "")])
        .with_group(G::Checkpoint).with_hot(R::NONE),

    // 9. Edge Capabilities: Remote Cluster, Vault & Browser Bridge (7)
    kr_ro("remote.machines", R::EXEC_WRITERS, perm("explicit", "readonly_cluster_query", SRC),
        "List connected ZTerm daemon machines and cluster peers.",
        &[opt("purpose", Str, "")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("remote.exec", R::EDGE_EXEC.or(R::CEO), perm("explicit", "zterm_credential_and_safety", SRC),
        "Run remote shell command via ZTerm (auto-detaches >5s).",
        &[req("device", Str, "Target device ID or name"), req("command", Str, "Remote shell command"), opt("useSudo", Bool, "Inject stored sudo password via stdin"), opt("timeoutSec", Int, "Default 60 (managed 600, max 3600)"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' (default) or 'all'."), opt("purpose", Str, "Concise purpose")])
        .with_group(G::Edge).with_hot(R::NONE)
        .with_l2("Fast commands (<=5s) return inline; >5s (or managed=true) auto-detach into ManagedExecJob and return jobId—call turn.end to wait."),
    kr_mut("node.upgrade", R::MGR, perm("ceo", "cluster_ota_only", SRC),
        "Trigger remote OTA upgrade on one or all silent cluster nodes.",
        &[req("nodeId", Str, "Peer nodeId or 'all'"), opt("onlySilentPlatforms", Bool, "Skip macOS/Android (default true)"), opt("force", Bool, "Default true"), opt("downloadUrl", Str, "Optional binary URL"), opt("version", Str, "Optional target version"), opt("restart", Bool, "Default true")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("vault.request_credential", R::MGR, perm("explicit", "explicit_only", SRC),
        "Prompt UI Password Vault dialog for missing machine credential.",
        &[req("device", Str, "Target deviceId"), opt("machineName", Str, "Display name"), opt("username", Str, "Username"), opt("credentialKind", StrEnum(&["sudo", "ssh", "login"]), "Default login"), opt("reason", Str, "Why needed"), opt("screenshotPath", Str, "Optional local image path"), opt("screenshotDataUrl", Str, "Optional data:image/... URL")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_ro("browser.nodes", R::EDGE_EXEC.or(R::CEO), perm("explicit", "readonly_query", SRC),
        "List machines with browser-bridge capability and sessions.",
        &[opt("purpose", Str, "")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("browser.op", R::EDGE_EXEC.or(R::CEO), perm("explicit", "arbitrator_agent_active", "crates/ha-operators/src/browser_bridge_op.rs:332"),
        "Execute atomic browser op (open/navigate/snapshot/click/fill/extract/screenshot/wait/close/status).",
        &[opt("device", Str, "Target deviceId (default 'local')"), req("sessionId", Str, "Browser session ID"), req("op", StrEnum(&["open", "navigate", "snapshot", "click", "fill", "extract", "screenshot", "wait", "close", "status"]), ""), opt("url", Str, "URL"), opt("selector", Str, "Selector or ref"), opt("text", Str, "Input text"), opt("script", Str, "JS expression"), opt("timeoutMs", Int, "Default 15000"), opt("spaceName", Str, "ego-browser TaskSpace"), opt("cdpPort", Int, "Chrome CDP port (default 9222)")])
        .with_group(G::Edge).with_hot(R::NONE)
        .with_l2("Example: browser.op(sessionId=\"s1\", op=\"open\", url=\"https://example.com\")."),
    kr_mut("browser.takeover", R::MGR, perm("explicit", "arbitrator_human_handoff", "crates/ha-operators/src/browser_bridge_op.rs:332"),
        "Hand over browser session to human via ZTerm takeover page.",
        &[opt("device", Str, "Target deviceId (default 'local')"), req("sessionId", Str, "Browser session ID"), req("reason", Str, "Reason takeover is needed"), opt("waitForResume", Bool, "Default true"), opt("timeoutSec", Int, "Default 300, max 1800")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("file.deliver", R::EXEC_WRITERS, perm("exec_agents", "zterm_delivery_guard", SRC),
        "Deliver a local file or image to paired mobile/desktop terminal(s) via ZTerm (with 48h offline queue).",
        &[opt("action", StrEnum(&["send", "list", "status"]), "Default 'send'"), opt("path", Str, "Local file path (required for action='send')"), opt("target", Str, "'mobile' (default), 'all', or deviceId/name"), opt("message", Str, "Optional caption/message"), opt("attachmentId", Str, "Required for action='status'")])
        .with_group(G::Edge).with_hot(R::MGR)
        .with_l2("Calls live ZTerm /api/v1/deliveries. Online mobile clients receive immediately in Download/zterm with notification; offline clients receive on reconnect (48h queue)."),
    kr_mut("file.hub", R::EXEC_WRITERS, perm("exec_agents", "zterm_file_hub_guard", SRC),
        "Interact with ZTerm shared File Hub (T2S NAS): config, list, put, pull, or delete.",
        &[req("action", StrEnum(&["config", "list", "put", "pull", "delete"]), ""), opt("path", Str, "Local file path for action='put'"), opt("fileName", Str, "Optional override filename for action='put'"), opt("note", Str, "Optional note for action='put'"), opt("itemId", Str, "Item ID for pull/delete"), opt("destDir", Str, "Optional destination dir for action='pull'")])
        .with_group(G::Edge).with_hot(R::NONE)
        .with_l2("Calls live ZTerm /v1/file-hub/* (SHA-256 verified pull, streaming put for large files)."),
    kr_mut("file.sync", R::EXEC_WRITERS, perm("exec_agents", "zterm_sync_guard", SRC),
        "Incremental folder sync via `zterm sync` (publish/pull/status --json).",
        &[req("action", StrEnum(&["publish", "pull", "status"]), ""), opt("source", Str, "Local/remote source dir or URL"), opt("target", Str, "Target dir or URL (--dest for pull)"), opt("channel", Str, "Optional sync channel name"), opt("exclude", Str, "Comma-separated exclude globs for publish"), opt("preserve", Str, "Comma-separated preserve globs for pull")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("image.generate", R::EXEC_WRITERS, perm("exec_agents", "provider_image_gen_guard", SRC),
        "Generate or edit an image via configured image_gen provider route.",
        &[req("prompt", Str, "Image prompt or edit instructions"), opt("referenceImages", StrArray, "Up to 5 local reference image paths"), opt("size", Str, "e.g. '1024x1024', '1536x1024', 'auto'"), opt("aspectRatio", Str, "e.g. '1:1', '16:9', '9:16', '3:4'"), opt("quality", StrEnum(&["low", "medium", "high", "auto"]), ""), opt("transparentBackground", Bool, "Default false"), opt("outputPath", Str, "Optional workspace copy path"), opt("providerId", Str, "Optional provider override"), opt("model", Str, "Optional model override"), opt("deliverToMobile", Bool, "Default true (override config)")])
        .with_group(G::Workspace).with_hot(R::EXEC_WRITERS)
        .with_l2("Saves magic-byte verified image to ~/Downloads/humanagent-images (configurable), returns lightweight metadata (zero base64 in history), auto-pushes to mobile via ZTerm (pass deliverToMobile=false for intermediate drafts), and displays inline on desktop/mobile UI. Inspect once via read_image(path)."),

    // 10. Reviewer Report & Unconditional Turn Yield (2)
    kr_mut("review.write_report", R::SUB_REVIEWER, perm("reviewer", "review_md_contract", SRC),
        "Write standalone Reviewer Markdown report and return reportPath.",
        &[opt("title", Str, "Optional report heading."), req("content", Str, "Full Markdown report (verified files, Gate 1 correctness, Gate 2 plan conformance, itemized blocking defects vs advisory notes).")])
        .with_group(G::Task).with_hot(R::SUB_REVIEWER)
        .with_l2("Saves to ~/.humanagent/reviews/<ticket-or-task>.md. Pass returned reportPath into turn.end(verdict=..., reportPath=...)."),
    kr_exit("turn.end", EndTurnAlways, R::ALL, perm("all_agents", "turn_end_authority_conservation", "crates/ha-operators/src/fsm/object_coupling_table.rs:1"),
        "Commit checkpoint and end current turn.",
        &[req("outcome", StrEnum(&["succeeded", "failed", "stopped"]), ""), opt_for("verdict", StrEnum(&["ok", "rejected"]), "Required for Reviewer: 'ok' or 'rejected'.", R::SUB_REVIEWER), opt_for("reportPath", Str, "Required for Reviewer: path from review.write_report.", R::SUB_REVIEWER), opt("title", Str, ""), req("summary", Str, "Mandatory summary committed to checkpoint / returned to issuer."), opt("detail", Str, ""), opt("purpose", Str, ""), opt("process", Str, ""), opt("result", Str, ""), opt_for("userSummary", Str, "Optional progress/standby note shown to user (Explicit/CEO only).", R::MGR), opt("deliveryOutcome", StrEnum(DELIVERY_OUTCOMES), "Structured delivery state."), opt("waitSinceBoardSeq", Int, "Highest observed Swarm Board seq."), opt("wakeOn", StrEnum(&["mentions", "any"]), "Board wakeup filter.")])
        .with_group(G::Core).with_hot(R::ALL)
        .with_l2("Commit a 3-layer checkpoint and yield once execution responsibility has a valid destination (handed off, returned to creator, or parked in recoverable wait). Example: turn.end(outcome=\"succeeded\", summary=\"...\")."),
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
    http_op(
        "zterm.deliver",
        "human_ui_only",
        &[
            opt("path", Str, ""),
            opt("cwd", Str, ""),
            opt("target", Str, ""),
            opt("message", Str, ""),
        ],
    ),
    http_op(
        "zterm.hub_pull",
        "human_ui_only",
        &[opt("itemId", Str, ""), opt("destDir", Str, "")],
    ),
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
    http_op("workspace.delete", "human_ui_only", &[opt("force", Bool, "")]),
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

pub fn lookup_tool_group(id: ToolGroupId) -> &'static ToolGroupRow {
    select(TOOL_GROUP_TABLE, |r| r.id == id)
        .expect("TOOL_GROUP_TABLE must cover every ToolGroupId variant")
}

pub fn lookup_tool_group_by_code(code: &str) -> Option<&'static ToolGroupRow> {
    let target = code.trim();
    select(TOOL_GROUP_TABLE, |r| r.code.eq_ignore_ascii_case(target))
}

pub fn lookup_role_tool_budget_ceiling(mask: RoleSurfaceMask) -> Option<usize> {
    select(ROLE_TOOL_SURFACE_BUDGET_TABLE, |r| r.mask == mask).map(|r| r.max_l1_tokens)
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
