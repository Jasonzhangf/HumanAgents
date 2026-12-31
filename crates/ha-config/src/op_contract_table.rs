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

/// Canonical orthogonal base role taxonomy (6 base roles unifying the 13 atomic surface masks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BaseRole {
    Ceo,
    Explicit,
    Implicit,
    SubWorker,
    /// Unifies `SUB_REVIEWER`, `AUDITOR`, and `SUB_AUDITOR`.
    Verifier,
    /// Unifies `PATROL` and `MEMORY`.
    Sentinel,
}

/// Capability modifier overlays applied on top of orthogonal base roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RoleCapabilityOverlay {
    pub tech_master: bool,
    pub design_session: bool,
    pub write_capable: bool,
    pub user_facing: bool,
    pub review_report: bool,
    pub memory_curation: bool,
    pub patrol_ops: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleSurfaceMask(pub u16);

impl RoleSurfaceMask {
    pub const NONE: Self = Self(0);

    // 13 disjoint atomic surface bits preserve exact Boolean membership/exclusion checks.
    pub const CEO: Self = Self(1 << 0);
    pub const EXPLICIT: Self = Self(1 << 1);
    pub const PATROL: Self = Self(1 << 2);
    pub const IMPLICIT: Self = Self(1 << 3);
    pub const MEMORY: Self = Self(1 << 4);
    pub const AUDITOR: Self = Self(1 << 5);
    pub const TECH_MASTER: Self = Self(1 << 6);
    pub const SUB_REVIEWER: Self = Self(1 << 7);
    pub const SUB_AUDITOR: Self = Self(1 << 8);
    pub const SUB_WORKER: Self = Self(1 << 9);
    pub const DESIGN_AUTHOR: Self = Self(1 << 10);
    pub const DESIGN_READONLY: Self = Self(1 << 11);
    pub const SUB_TECH_MASTER: Self = Self(1 << 12);

    // 6 canonical orthogonal base-role groups (VERIFIER & SENTINEL unify derived variants).
    pub const VERIFIER: Self = Self(Self::SUB_REVIEWER.0 | Self::AUDITOR.0 | Self::SUB_AUDITOR.0);
    pub const SENTINEL: Self = Self(Self::PATROL.0 | Self::MEMORY.0);

    // Capability modifier overlays for specialized profiles.
    pub const OVERLAY_TECH: Self = Self(Self::TECH_MASTER.0 | Self::SUB_TECH_MASTER.0);
    pub const OVERLAY_DESIGN: Self = Self(Self::DESIGN_AUTHOR.0 | Self::DESIGN_READONLY.0);

    pub const MGR: Self = Self(Self::CEO.0 | Self::EXPLICIT.0);
    pub const USER_FACING: Self = Self(Self::MGR.0 | Self::TECH_MASTER.0);
    pub const MGR_PATROL: Self = Self(Self::MGR.0 | Self::PATROL.0);
    pub const ORCH: Self = Self(Self::MGR_PATROL.0 | Self::IMPLICIT.0);
    pub const EXEC_WRITERS: Self = Self(Self::ORCH.0 | Self::SUB_WORKER.0 | Self::OVERLAY_TECH.0);
    pub const WORKSPACE_WRITERS: Self = Self(
        Self::EXPLICIT.0
            | Self::PATROL.0
            | Self::IMPLICIT.0
            | Self::SUB_WORKER.0
            | Self::OVERLAY_TECH.0
            | Self::DESIGN_AUTHOR.0,
    );
    pub const EDGE_EXEC: Self = Self(
        Self::EXPLICIT.0 | Self::PATROL.0 | Self::IMPLICIT.0 | Self::SUB_WORKER.0 | Self::OVERLAY_TECH.0,
    );
    pub const CONSOLE_ALL: Self = Self(
        Self::CEO.0
            | Self::EXPLICIT.0
            | Self::IMPLICIT.0
            | Self::SENTINEL.0
            | Self::AUDITOR.0
            | Self::TECH_MASTER.0,
    );
    pub const ALL_NON_DESIGN: Self = Self(
        Self::CEO.0
            | Self::EXPLICIT.0
            | Self::IMPLICIT.0
            | Self::SUB_WORKER.0
            | Self::VERIFIER.0
            | Self::SENTINEL.0
            | Self::OVERLAY_TECH.0,
    );
    pub const DESIGN_BOTH: Self = Self::OVERLAY_DESIGN;
    pub const ALL: Self = Self(Self::ALL_NON_DESIGN.0 | Self::OVERLAY_DESIGN.0);
    pub const MCP_EXECUTORS: Self = Self(
        Self::ALL.0 & !(Self::CEO.0 | Self::EXPLICIT.0 | Self::IMPLICIT.0 | Self::MEMORY.0),
    );
    pub const CUA_EXECUTORS: Self = Self(Self::SUB_WORKER.0 | Self::OVERLAY_TECH.0);

    pub const fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
    pub const fn contains(self, bit: Self) -> bool {
        (self.0 & bit.0) == bit.0
    }

    /// Maps any atomic surface mask onto its canonical 6-role base identity.
    pub const fn base_role(self) -> Option<BaseRole> {
        match self.0 {
            x if x == Self::CEO.0 => Some(BaseRole::Ceo),
            x if x == Self::EXPLICIT.0 => Some(BaseRole::Explicit),
            x if x == Self::IMPLICIT.0 || x == Self::DESIGN_READONLY.0 => Some(BaseRole::Implicit),
            x if x == Self::SUB_WORKER.0
                || x == Self::TECH_MASTER.0
                || x == Self::SUB_TECH_MASTER.0
                || x == Self::DESIGN_AUTHOR.0 =>
            {
                Some(BaseRole::SubWorker)
            }
            x if x == Self::AUDITOR.0
                || x == Self::SUB_REVIEWER.0
                || x == Self::SUB_AUDITOR.0 =>
            {
                Some(BaseRole::Verifier)
            }
            x if x == Self::PATROL.0 || x == Self::MEMORY.0 => Some(BaseRole::Sentinel),
            _ => None,
        }
    }

    /// Returns the orthogonal capability modifier overlay flags for an atomic surface mask.
    pub const fn capability_overlay(self) -> RoleCapabilityOverlay {
        RoleCapabilityOverlay {
            tech_master: (self.0 & Self::OVERLAY_TECH.0) != 0,
            design_session: (self.0 & Self::OVERLAY_DESIGN.0) != 0,
            write_capable: (self.0 & Self::WORKSPACE_WRITERS.0) != 0,
            user_facing: (self.0 & (Self::USER_FACING.0 | Self::AUDITOR.0)) != 0,
            review_report: self.0 == Self::SUB_REVIEWER.0,
            memory_curation: self.0 == Self::MEMORY.0,
            patrol_ops: self.0 == Self::PATROL.0,
        }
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
    StrMapEnum(&'static [&'static str]),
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
    Mcp,
    Evolution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolGroupRow {
    pub id: ToolGroupId,
    pub code: &'static str,
    pub summary: &'static str,
}

// @table:config object=ToolGroup module=op_contract_table
pub const TOOL_GROUP_TABLE: &[ToolGroupRow] = &[
    ToolGroupRow { id: ToolGroupId::Core, code: "core", summary: "Core & help/call bridge" },
    ToolGroupRow { id: ToolGroupId::Workspace, code: "workspace", summary: "Files, images, shell" },
    ToolGroupRow { id: ToolGroupId::Code, code: "code", summary: "Code search & AST" },
    ToolGroupRow { id: ToolGroupId::Swarm, code: "swarm", summary: "Spawn, message, board" },
    ToolGroupRow { id: ToolGroupId::Task, code: "task", summary: "Title, accept, close, plan" },
    ToolGroupRow { id: ToolGroupId::Approval, code: "approval", summary: "Ask, approvals, inbox" },
    ToolGroupRow { id: ToolGroupId::BugTicket, code: "ledger", summary: "Bugs & tickets" },
    ToolGroupRow { id: ToolGroupId::Checkpoint, code: "checkpoint", summary: "Save, load, tree" },
    ToolGroupRow { id: ToolGroupId::Patrol, code: "patrol", summary: "Timers & patrol" },
    ToolGroupRow { id: ToolGroupId::Edge, code: "edge", summary: "Remote, deliver, browser, OTA" },
    ToolGroupRow { id: ToolGroupId::Admin, code: "admin", summary: "Workspaces, policy, QQ" },
    ToolGroupRow { id: ToolGroupId::Memory, code: "memory", summary: "Memory proposals" },
    ToolGroupRow { id: ToolGroupId::Mcp, code: "mcp", summary: "Lazy MCP tools/resources" },
    ToolGroupRow { id: ToolGroupId::Evolution, code: "evolution", summary: "TechMaster self-evolution, tests & rollback" },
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
    RoleToolSurfaceBudgetRow { name: "IMPLICIT", mask: RoleSurfaceMask::IMPLICIT, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "SUB_WORKER", mask: RoleSurfaceMask::SUB_WORKER, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "VERIFIER", mask: RoleSurfaceMask::VERIFIER, max_l1_tokens: 2_000 },
    RoleToolSurfaceBudgetRow { name: "SENTINEL", mask: RoleSurfaceMask::SENTINEL, max_l1_tokens: 2_000 },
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
const fn req_for(
    name: &'static str,
    ty: ParamType,
    desc: &'static str,
    visible_roles: RoleSurfaceMask,
) -> ParamSpec {
    ParamSpec {
        name,
        ty,
        required: true,
        desc,
        visible_roles,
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

    pub const fn expose(mut self, hot_roles: RoleSurfaceMask) -> Self {
        self.expose_to_model = true;
        self.hot_roles = hot_roles;
        self
    }

    pub const fn with_l2(mut self, l2_guide: &'static str) -> Self {
        self.l2_guide = l2_guide;
        self
    }
}

const fn row_full(
    (name, aliases): (&'static str, &'static [&'static str]),
    (expose_to_model, requires_active_ceo_node): (bool, bool),
    (backend, exec_class, turn_exit): (OpBackend, OpExecClass, TurnExitMode),
    (roles, permission): (RoleSurfaceMask, PermissionMeta),
    (description, params): (&'static str, &'static [ParamSpec]),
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
        (name, &[]),
        (false, false),
        (OpBackend::WorkspaceToolOp, OpExecClass::PureReadonly, TurnExitMode::Continue),
        (roles, p),
        (desc, params),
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
        (name, &[]),
        (false, false),
        (OpBackend::WorkspaceToolOp, OpExecClass::Mutating, TurnExitMode::Continue),
        (roles, p),
        (desc, params),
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
        (name, &[]),
        (false, false),
        (OpBackend::KernelRuntime, OpExecClass::ReadQuery, TurnExitMode::Continue),
        (roles, p),
        (desc, params),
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
        (name, aliases),
        (false, false),
        (OpBackend::KernelRuntime, OpExecClass::ReadQuery, TurnExitMode::Continue),
        (roles, p),
        (desc, params),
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
        (name, &[]),
        (false, false),
        (OpBackend::KernelRuntime, OpExecClass::ReadQuery, TurnExitMode::Continue),
        (roles, p),
        (desc, params),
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
        (name, &[]),
        (false, false),
        (OpBackend::KernelRuntime, OpExecClass::Mutating, TurnExitMode::Continue),
        (roles, p),
        (desc, params),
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
        (name, aliases),
        (false, false),
        (OpBackend::KernelRuntime, OpExecClass::Mutating, TurnExitMode::Continue),
        (roles, p),
        (desc, params),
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
        (name, &[]),
        (false, false),
        (OpBackend::KernelRuntime, OpExecClass::Mutating, TurnExitMode::Continue),
        (roles, p),
        (desc, params),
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
        (name, &[]),
        (false, false),
        (OpBackend::KernelRuntime, OpExecClass::Mutating, exit),
        (roles, p),
        (desc, params),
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
        (name, &[]),
        (false, true),
        (OpBackend::KernelRuntime, OpExecClass::Mutating, exit),
        (roles, p),
        (desc, params),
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
        (name, &[]),
        (false, false),
        (OpBackend::KernelRuntime, OpExecClass::Mutating, exit),
        (roles, p),
        (desc, params),
    )
}

use ParamType::{
    AnyObj, Bool, BoolMap, Int, IntArray, Num, Obj, ObjArray, Str, StrArray, StrEnum, StrMap,
    StrMapEnum,
};
use RoleSurfaceMask as R;
use ToolGroupId as G;
use TurnExitMode::{EndTurnAlways, EndTurnWhenSelfTask};

const DEP_REQ_ENUM: &[&str] = &["submitted", "accepted", "verified"];
const SRC: &str = "crates/ha-config/src/op_contract_table.rs:1";
const PURPOSE_DESC: &str = "Short purpose.";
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
const CLOSEOUT_CHECKLIST_PARAMS: &[ParamSpec] = &[
    opt("goalsDone", Bool, "All requested goals are complete."),
    opt("verified", Bool, "Changes/outputs were verified (or true if N/A)."),
    opt("resourcesCleaned", Bool, "Created temp files, processes, worktrees, or ad-hoc resources are cleaned up (or true if none)."),
];
const PLAN_STEP_PARAMS: &[ParamSpec] = &[
    opt("id", Str, "Optional stable step id (defaults to step-1..N)."),
    req("title", Str, "Short imperative step title (2-8 words)."),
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
        "Step status (keep one in_progress).",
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
    opt("rememberForProject", Bool, ""),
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
const SWARM_ROLES_ORCH_CHILD: &[&str] = &["worker", "reviewer", "auditor"];
const SWARM_ROLES_MANAGER: &[&str] = &["", "lead", "worker", "reviewer"];

#[derive(Debug, Clone, Copy)]
pub struct SwarmRoleSurfaceRow {
    pub mask: RoleSurfaceMask,
    pub allowed_roles: &'static [&'static str],
}

// @table:permissions object=SwarmRoleSurface module=op_contract_table
pub const SWARM_ROLE_SURFACE_TABLE: &[SwarmRoleSurfaceRow] = &[
    SwarmRoleSurfaceRow { mask: RoleSurfaceMask::IMPLICIT, allowed_roles: SWARM_ROLES_ORCH_CHILD },
    SwarmRoleSurfaceRow { mask: RoleSurfaceMask::TECH_MASTER, allowed_roles: SWARM_ROLES_ORCH_CHILD },
    SwarmRoleSurfaceRow { mask: RoleSurfaceMask::EXPLICIT, allowed_roles: SWARM_ROLES_MANAGER },
    SwarmRoleSurfaceRow { mask: RoleSurfaceMask::CEO, allowed_roles: SWARM_ROLES_MANAGER },
    SwarmRoleSurfaceRow { mask: RoleSurfaceMask::PATROL, allowed_roles: SWARM_ROLES_MANAGER },
];

/// Returns the role-scoped `swarm.spawn` `role`/`subagentRole` enum admitted by
/// `SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE`.
pub fn allowed_swarm_roles_for_mask(mask: RoleSurfaceMask) -> &'static [&'static str] {
    select(SWARM_ROLE_SURFACE_TABLE, |row| row.mask == mask)
        .map(|row| row.allowed_roles)
        .unwrap_or(SWARM_ROLES)
}
const SWARM_SHARD_PARAMS: &[ParamSpec] = &[
    req("title", Str, ""),
    req("directive", Str, ""),
    opt("goalId", Str, ""),
    opt("tags", StrArray, ""),
    opt("writeScope", StrArray, ""),
    opt("dependsOn", StrArray, ""),
    opt_for("cloneContext", Bool, "", R::TECH_MASTER),
];
const SWARM_SPAWN_PARAMS: &[ParamSpec] = &[
    req("title", Str, ""),
    req("directive", Str, ""),
    opt("goalId", Str, ""),
    opt("tags", StrArray, ""),
    opt("role", StrEnum(SWARM_ROLES), ""),
    opt("subagentRole", StrEnum(SWARM_ROLES), ""),
    opt_for("taskKind", StrEnum(TASK_KINDS), "", R::MGR_PATROL),
    opt("deliveryMode", StrEnum(DELIVERY_MODES), ""),
    opt("targetTaskId", Str, ""),
    opt("afterTaskId", Str, ""),
    opt_for("toAgentKey", Str, "", R::MGR_PATROL),
    opt_for("leaderAgentKey", Str, "", R::MGR_PATROL),
    opt_for("parentTaskId", Str, "", R::IMPLICIT),
    opt("dependsOn", StrArray, ""),
    opt_for("dependencyRequirements", StrMapEnum(DEP_REQ_ENUM), "", R::IMPLICIT),
    opt_for("requiresManagerAcceptance", Bool, "", R::IMPLICIT),
    opt("writeScope", StrArray, ""),
    opt("workspaceCwd", Str, ""),
    opt_for("ticketId", Str, "", R::MGR_PATROL),
    opt("bugIds", StrArray, ""),
    opt("providerId", Str, ""),
    opt("wakePolicy", StrEnum(&["each", "all"]), ""),
    opt_for("forkFromTaskId", Str, "", R::IMPLICIT),
    opt_for("cloneContext", Bool, "", R::TECH_MASTER),
    opt_for("shards", ObjArray(SWARM_SHARD_PARAMS), "", R::ORCH.or(R::TECH_MASTER)),
];

// @table:config object=OperationContract module=op_contract_table
pub const OPERATION_CONTRACT_TABLE: &[OpContractRow] = &[
    // 0. Layer-1 / Layer-2 Meta-Tool Bridge (2, internal compat only)
    kr_ro("tool.help", R::ALL, perm("all_agents", "readonly_query", SRC),
        "Get tool schemas.",
        &[opt("group", Str, ""), opt("names", StrArray, "")])
        .with_group(G::Core)
        .with_l2("Retired from model surface in tool-schema-v2."),
    kr_mut("tool.call", R::ALL, perm("all_agents", "meta_tool_unwrap", SRC),
        "Call cold tool.",
        &[req("name", Str, ""), opt("arguments", AnyObj, "")])
        .with_group(G::Core).expose(R::ALL)
        .with_l2("Controlled bridge for authorized Layer-2 cold tools (still enforced by each role's PDP mask). Common names: image.generate, workspace.create, node.upgrade, plugin.stage, plugin.rehearse, plugin.promote, plugin.rollback, upgrade.inbox_list, upgrade.triage, tech_master.evolution_inspect, mcp.list_servers, mcp.list_tools, cua.op, cua.batch, cua.reset, comm.send (orchestrators only), swarm.rewire, user.habits_save, charter.read, charter.update. Example: tool.call(name=\"image.generate\", arguments={\"prompt\":\"...\"})."),

    // 1. Workspace & Code Intelligence Operators (10)
    ws_ro("read_file", R::ALL, perm("all_agents", "sandbox_read", SRC),
        "Read text file.",
        &[req("path", Str, ""), opt("purpose", Str, PURPOSE_DESC)])
        .with_group(G::Workspace).expose(R::ALL)
        .with_l2("Alias: file.read. Example: read_file(path=\"src/main.rs\")."),
    ws_ro("read_image", R::ALL, perm("all_agents", "sandbox_read", SRC),
        "Read local image once.",
        &[req("path", Str, ""), opt("purpose", Str, PURPOSE_DESC)])
        .with_group(G::Workspace).expose(R::ALL)
        .with_l2("Image bytes are sent ONLY in the next single model request; subsequent turns retain only a text placeholder. Re-call read_image if needed. Example: read_image(path=\"screenshots/home.png\")."),
    ws_mut("write_file", R::WORKSPACE_WRITERS, perm("exec_agents", "sandbox_write_scope", SRC),
        "Write workspace file.",
        &[req("path", Str, ""), req("content", Str, ""), opt("purpose", Str, PURPOSE_DESC)])
        .with_group(G::Workspace).expose(R::WORKSPACE_WRITERS)
        .with_l2("Alias: file.write. Example: write_file(path=\"docs/note.md\", content=\"...\")."),
    ws_mut("edit_file", R::WORKSPACE_WRITERS, perm("exec_agents", "sandbox_write_scope", SRC),
        "Replace exact text in file.",
        &[req("path", Str, ""), req("oldText", Str, ""), req("newText", Str, ""), opt("purpose", Str, PURPOSE_DESC)])
        .with_group(G::Workspace).expose(R::WORKSPACE_WRITERS)
        .with_l2("Alias: file.edit. `oldText` must match exact existing text including whitespace."),
    ws_mut("exec_command", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "sandbox_and_safety_guard", SRC),
        "Run shell (>12s detaches; default timeout 600s, max 3600s).",
        &[req("command", Str, ""), opt("purpose", Str, ""), opt("timeoutMs", Int, "Optional timeout in ms (never truncates a larger timeoutSecs)."), opt("timeoutSecs", Int, "Hard kill limit secs (15..3600, default 600; never lower to detach—use managed=true; use >=60 or omit for find/wide scans/compound checks)."), opt("managed", Bool, "Detach after 500ms fast-fail check."), opt("wakePolicy", StrEnum(&["each", "all"]), "")])
        .with_group(G::Workspace).with_hot(R::NONE)
        .with_l2("Alias: shell. Commands >12s (or managed=true) losslessly auto-detach into ManagedExecJob and return jobId plus effective/default/max timeoutSecs (do NOT pass timeoutSecs=5 to detach; use managed=true). Do NOT pass short timeoutSecs<=15 on directory find, wide scans, or compound inspection commands—use >=60 or omit to keep the 600s default. Adjust a running job live via exec.set_timeout(jobId, timeoutSecs). On timeout notification, call exec.status(jobId) to inspect status/logTail. Immediately call turn.end(outcome=\"succeeded\", deliveryOutcome=\"handed_off\") to sleep until interrupt delivery wakes you (never spin-poll exec.status in the same turn)."),
    ws_ro("code.search", R::ALL, perm("all_agents", "readonly_code_intel", SRC),
        "Search text and files.",
        &[req("query", Str, ""), opt("scope", Str, ""), opt("limit", Num, "")])
        .with_group(G::Code).with_hot(R::NONE)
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
        .with_group(G::Code).with_hot(R::NONE)
        .with_l2("Example: code.query(symbol=\"handle_kernel_tool\", scope=\"crates/ha-runtime\", maxDepth=2, limit=25)."),

    // 2. Unified Swarm Orchestration Primitives (7)
    kr_mut_alias("swarm.spawn", &["task.create"], R::ORCH.or(R::TECH_MASTER), perm("ceo", "explicit_or_ceo_target_only", SRC),
        "Spawn task.",
        SWARM_SPAWN_PARAMS)
        .with_group(G::Swarm).expose(R::ORCH.or(R::TECH_MASTER))
        .with_l2("Alias: task.create. Soft role routing: Explicit understands user intent and delegates execution to Implicit (omit role) rather than executing or spawning workers directly by default. Implicit executes simple tasks directly, or draws a full DAG and uses shards=[...] in one turn for >=2 independent read-only tracks or orthogonal disjoint writeScope slices in the same Git worktree (wakePolicy=\"each\" wakes per shard and \"all\" waits for the full wave barrier), then spawns role=\"reviewer\" for 4D pre-delivery review before returning. Direct TechMaster dispatches workers inheriting its provider/model (and may pass cloneContext=true ONLY as Stage-3 fallback after steer + blank-context respawn both still refuse, cloning TechMaster's own partial breakthrough execution context into the worker). Format directive / shards[].directive with the soft Standard Dispatch Task Sheet (`目标/问题清单`, `目标路径与范围`, `约束与边界`, `交付与验收`; soft, unvalidated). Example: swarm.spawn(title=\"...\", directive=\"...\")."),
    kr_mut("swarm.send", R::CONSOLE_ALL, perm("all_agents", "explicit_coalesce_only", SRC),
        "Steer task.",
        &[req("targetTaskId", Str, ""), req("message", Str, ""), opt("deliveryMode", StrEnum(&["steer", "queue"]), "")])
        .with_group(G::Swarm).expose(R::CONSOLE_ALL)
        .with_l2("Preferred Tier-1 mid-flight change: steer or queue an active task by targetTaskId instead of stopping. For cross-role questions or escalations without a taskId, use escalate.op(action=\"ask_agent\", ...). Example: swarm.send(targetTaskId=\"task-123\", message=\"Also check edge case\", deliveryMode=\"steer\")."),
    kr_mut("comm.send", R::CONSOLE_ALL, perm("all_agents", "explicit_coalesce_only", SRC),
        "Message role.",
        &[req("toAgentKey", Str, ""), req("message", Str, ""), opt("subject", Str, ""), opt("wake", Bool, "")])
        .with_group(G::Swarm).with_hot(R::NONE)
        .with_l2("Role-addressed messaging (never pass taskId or sessionId; kernel routes to the target role's sole external ingress session). Example: comm.send(toAgentKey=\"proj-abc:explicit\", message=\"Status update\", subject=\"Progress\")."),
    kr_ro_alias("swarm.list", &["scope.status", "board.read"], R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "List tasks.",
        &[opt("projectId", Str, ""), opt("onlySubagents", Bool, ""), opt("includeTickets", Bool, ""), opt("includeHistory", Bool, ""), opt("limit", Num, ""), opt("compact", Bool, "")])
        .with_group(G::Swarm).with_hot(R::NONE)
        .with_l2("Aliases: scope.status, board.read. Also returns live project online concurrency under swarmSlots (activeOnlineCount, maxConcurrency, availableSlots, overCapacityBy, breakdown: {interactive, lead, worker}, onlineTaskIds). Example: swarm.list(onlySubagents=true, includeTickets=false)."),
    kr_ro_alias("swarm.read", &["task.inspect"], R::ALL_NON_DESIGN, perm("all_agents", "scoped_read", SRC),
        "Read task.",
        &[opt("taskId", Str, ""), opt("checkpointId", Str, ""), opt("indexId", Str, ""), opt("ticketId", Str, ""), opt("includeTranscript", Bool, ""), opt("transcriptLimit", Int, ""), opt("compact", Bool, ""), opt("keyword", Str, "Search journal"), opt("kinds", StrArray, "Filter kinds"), opt("seq", Int, "Exact seq full"), opt("fromSeq", Int, ""), opt("toSeq", Int, ""), opt("full", Bool, "Untruncated"), opt("charOffset", Int, ""), opt("charLimit", Int, "")])
        .with_group(G::Swarm).with_hot(R::NONE)
        .with_l2("Alias: task.inspect. For checkpoint tree/history or saved live-turn traces, use checkpoint.tree / checkpoint.read."),
    kr_mut_alias("swarm.post", &["board.post"], R::ALL_NON_DESIGN, perm("all_agents", "explicit_coalesce_only", SRC),
        "Post timestamped message to Swarm Board with mentions.",
        &[req("text", Str, "Message text."), opt("kind", StrEnum(&["progress", "brief", "question", "handoff", "blocker", "note"]), "Message kind."), opt("mentions", StrArray, "Mentioned taskId or role targets.")])
        .with_group(G::Swarm).with_hot(R::NONE)
        .with_l2("Non-waking note example: swarm.post(kind=\"note\", text=\"milestone & pitfall\"). Mention example: swarm.post(kind=\"question\", text=\"@leader need input\", mentions=[\"leader\"])."),
    kr_ro_alias("swarm.board", &["board.messages"], R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "Read Swarm Board.",
        &[opt("since", Int, "Board seq cursor."), opt("seqs", IntArray, "Exact seq numbers."), opt("limit", Num, "Max messages."), opt("includeRoster", Bool, "Include live member roster."), opt("keyword", Str, "Search messages"), opt("kind", StrEnum(&["progress", "brief", "question", "handoff", "blocker", "note"]), "Filter by message kind."), opt("fromTaskId", Str, "Filter by author taskId or 'self'.")])
        .with_group(G::Swarm).with_hot(R::NONE)
        .with_l2("Examples: swarm.board(kind=\"note\", fromTaskId=\"self\"); swarm.board(kind=\"note\", includeRoster=true)."),
    kr_mut("swarm.model", R::ORCH, perm("explicit", "non_closed_only", SRC),
        "Switch a non-running task's providerId / model.",
        &[req("taskId", Str, "Target taskId."), opt("providerId", Str, "New providerId."), opt("model", Str, "New model."), opt("reason", Str, "Reason."), opt("resume", Bool, "Resume immediately.")])
        .with_group(G::Swarm).with_hot(R::NONE)
        .with_l2("Example: swarm.model(taskId=\"t-1\", providerId=\"rcc\", model=\"gpt-5\", resume=true)."),
    kr_mut("swarm.rewire", R::ORCH, perm("explicit", "non_closed_only", SRC),
        "Mutate dependencies or directive of a queued/waiting/blocked task.",
        &[req("taskId", Str, "Target non-terminal taskId."), opt("dependsOn", StrArray, "Replace full dependsOn list."), opt("addDependsOn", StrArray, "Upstream taskIds to add."), opt("removeDependsOn", StrArray, "Upstream taskIds to remove."), opt("dependencyRequirements", StrMapEnum(DEP_REQ_ENUM), "Optional taskId -> submitted|accepted|verified map."), opt("directive", Str, "Updated objective/strategy for queued/waiting task."), opt("title", Str, "Updated short title."), opt("reason", Str, "Why the task graph changed.")])
        .with_group(G::Swarm).with_hot(R::NONE)
        .with_l2("Tier-2 mid-flight DAG mutation: rewire queued/waiting/blocked edges without stopping. For running tasks use swarm.send(deliveryMode=\"steer\")."),
    kr_mut("swarm.stop", R::ORCH.or(R::TECH_MASTER), perm("explicit", "live_task_only", SRC),
        "Stop an obsolete child task (last resort after steering).",
        &[req("taskId", Str, "Target child taskId to stop (last resort after evaluating swarm.send steering)."), req("reason", Str, "Why steering cannot salvage this task."), opt("cascadeQueuedDependents", Bool, "Also stop queued downstream tasks depending on this task (default false).")])
        .with_group(G::Swarm).expose(R::ORCH.or(R::TECH_MASTER))
        .with_l2("Tier-3 last-resort mid-flight stop: only when steering (swarm.send) cannot salvage the branch."),

    // 3. Inbox & Task Lifecycle (12)
    kr_ro_alias("inbox.list", &["inbox.read"], R::ORCH.or(R::MEMORY), perm("all_agents", "readonly_query", SRC),
        "Read or search priority inbox items in batch.",
        &[
            opt("ids", StrArray, "Batch read IDs (full)."),
            opt("category", StrEnum(&["resource", "approval", "task", "memory", "watchdog"]), ""),
            opt("status", StrEnum(&["active", "queued", "claimed", "done", "all"]), "Default active."),
            opt("priority", StrEnum(&["p0", "p1", "p2", "p3"]), ""),
            opt("keyword", Str, "Search text."),
            opt("refTaskId", Str, "Filter refTaskId."),
            opt("includeDone", Bool, "Include done."),
            opt("compact", Bool, "Default true for list."),
            opt("full", Bool, "Untruncated summaries."),
            opt("offset", Int, "Default 0."),
            opt("limit", Int, "Default 20, max 100."),
            opt("charOffset", Int, "Default 0."),
            opt("charLimit", Int, "Default 8000, max 11000."),
        ])
        .with_group(G::Approval).with_hot(R::NONE)
        .with_l2("Alias: inbox.read. Listing/reading does not claim or complete items. Batch-read specific items with ids=[\"ibx-...\"] or filter with keyword/status/priority/refTaskId + offset/limit/charOffset/charLimit; never shell-read agent-inbox.json or .ha-tmp/spills/."),
    kr_mut_compat("inbox.claim", R::ORCH.or(R::MEMORY), perm("explicit", "inbox_fsm_claim", "crates/ha-operators/src/fsm/inbox_fsm_op.rs:20"),
        "Compat: kernel auto-claims presented queued inbox items.",
        &[req("ids", StrArray, "")])
        .with_group(G::Approval).with_hot(R::NONE),
    kr_mut_compat("inbox.complete", R::ORCH.or(R::MEMORY), perm("explicit", "inbox_fsm_complete", "crates/ha-operators/src/fsm/inbox_fsm_op.rs:20"),
        "Compat: kernel auto-completes handled inbox items on turn settle.",
        &[req("ids", StrArray, ""), opt("dismiss", Bool, "")])
        .with_group(G::Approval).with_hot(R::NONE),
    kr_ro_compat("session.list", R::MGR_PATROL.or(R::MEMORY).or(R::AUDITOR).or(R::TECH_MASTER), perm("all_agents", "readonly_query", SRC),
        "Compat: swarm.list(includeHistory=true).",
        &[opt("projectId", Str, ""), opt("limit", Num, "")])
        .with_group(G::Swarm).with_hot(R::NONE),
    kr_ro_compat("ticket.list", R::CONSOLE_ALL.or(R::SUB_AUDITOR).or(R::SUB_WORKER), perm("all_agents", "readonly_query", SRC),
        "Compat: swarm.list(includeTickets=true).",
        &[opt("projectId", Str, "")])
        .with_group(G::BugTicket).with_hot(R::NONE),
    kr_ro("comm.inbox", R::CONSOLE_ALL, perm("all_agents", "readonly_query", SRC),
        "Read or search messages from other agents.",
        &[
            opt("includeRead", Bool, "Include read."),
            opt("seqs", IntArray, "Batch read seqs."),
            opt("sinceSeq", Int, "seq > sinceSeq."),
            opt("fromAgent", Str, "Sender filter."),
            opt("keyword", Str, "Search text."),
            opt("compact", Bool, "Default true for list."),
            opt("full", Bool, "Untruncated messages."),
            opt("offset", Int, "Default 0."),
            opt("limit", Int, "Default 20, max 100."),
            opt("charOffset", Int, "Default 0."),
            opt("charLimit", Int, "Default 8000, max 11000."),
        ])
        .with_group(G::Approval).with_hot(R::NONE)
        .with_l2("Targeted queries (seqs/sinceSeq/fromAgent/keyword) include read history and do NOT advance the unread cursor. Use seqs=[...] + full=true + charOffset/charLimit to read full messages without spilling."),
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
    kr_mut("task.set_title", R::USER_FACING, perm("explicit", "non_closed_only", "crates/ha-operators/src/fsm/task_fsm_op.rs:413"),
        "Set title.",
        &[req("title", Str, ""), opt("taskId", Str, ""), opt("sessionTitle", Str, "")])
        .with_group(G::Task).with_hot(R::NONE)
        .with_l2("Emit in your first tool batch on every new natural-language user request (parallel with read_file/swarm.list/ask.user/swarm.spawn/task.close). Never copy raw user text or markdown headings."),
    kr_mut("task.update_goal", R::USER_FACING.or(R::IMPLICIT), perm_with_additional_actors("explicit", &["implicit"], "non_closed_only", "crates/ha-operators/src/fsm/task_fsm_op.rs:413"),
        "Update goal or multi-goal portfolio item via dynamic buoy.",
        &[
            req("mode", StrEnum(&["append", "replace"]), "append=add/supplement goal or portfolio item; replace=replace specific goalId item (when goalId set) or full Root Goal pivot (when goalId omitted, requires confirmFullGoalPivot=true)."),
            req("goal", Str, "Distilled goal/sub-constraint text, NOT raw user transcript."),
            opt("goalId", Str, "Portfolio goal short tag (e.g. 'goal:A'); keeps sibling goals unchanged."),
            opt("goalStatus", StrEnum(&["active", "waiting", "blocked", "done", "cancelled"]), "Optional status for this portfolio goalId item."),
            opt("linkedTaskIds", StrArray, "Optional child taskIds or cross-workspace ticketIds linked to this goalId."),
            opt("confirmFullGoalPivot", Bool, "Set true for unscoped mode=\"replace\" after reviewing full Goal->Steerings path."),
            opt("title", Str, "Optional updated task title (8-24 chars; ignored on append/scoped goalId once root title is set)."),
            opt("taskId", Str, ""),
        ])
        .with_group(G::Task).with_hot(R::NONE)
        .with_l2("Default user steering is a minor sub-branch adjustment under the Root Goal (handle without update_goal, or mode=\"append\" while returning to finish Root Goal). Think thrice across the full [Root Goal -> Steering #1..#N -> latest input] path before mode=\"replace\" (requires confirmFullGoalPivot=true)."),
    kr_mut("task.accept", R::MGR.or(R::IMPLICIT), perm_with_additional_actors("explicit", &["implicit"], "manager_current_delivery_only", "crates/ha-runtime/src/dispatch/task/mutate.rs"),
        "Accept the current submitted child task result (internal Manager decision).",
        &[req("taskId", Str, ""), opt("deliveryEventId", Str, "Submitted checkpoint ID (defaults to latest)."), opt("deliveryVersion", Num, "Submitted deliveryVersion (defaults to current).")])
        .with_group(G::Task).with_hot(R::NONE)
        .with_l2("Does not resolve a Bug or Ticket and does not create human approval or formal engineering verification."),
    kr_mut("task.reject", R::MGR.or(R::IMPLICIT), perm_with_additional_actors("explicit", &["implicit"], "manager_current_delivery_only", "crates/ha-runtime/src/dispatch/task/mutate.rs"),
        "Reject the current submitted task result and resume that task.",
        &[req("taskId", Str, "Task to decide."), opt("deliveryEventId", Str, "Submitted checkpoint ID (defaults to latest)."), opt("deliveryVersion", Num, "Submitted deliveryVersion (defaults to current)."), opt("reason", Str, "Required for a first rejection; may be omitted when idempotently replaying the same recorded rejection tuple.")])
        .with_group(G::Task).with_hot(R::NONE)
        .with_l2("A first decision requires a reason. Replaying the same deliveryEventId and deliveryVersion is idempotent; reason may be omitted on that replay. Replaying an old rejection does not resume a newer or terminal task."),

    kr_mut("task.delegate_selected", R::NONE, perm("kernel", "selected_task_transport_required", "crates/ha-runtime/src/dispatch/selected_task.rs"),
        "Prepare selected-task delegation from the current kernel task. Refuses until transport is available.",
        &[
            req("request_id", Str, "Delegation request identifier."),
            req("target", Str, "Selected delegation target."),
            req("prompt", Str, "Prompt for the selected target."),
        ])
        .with_group(G::Task),

    // 4. Workspace, External Gateway, Policy & Formal Task Closure (4)
    kr_mut("qqbot.send", R::MGR_PATROL, perm("explicit", "configured_channel_only", SRC),
        "Send text, image, or file to paired QQ user.",
        &[opt("text", Str, "Text message or caption."), opt("imagePath", Str, "Local image path."), opt("filePath", Str, "Local file path."), opt("fileName", Str, "Display filename.")])
        .with_group(G::Admin).expose(R::MGR_PATROL)
        .with_l2("Example: qqbot.send(text=\"Done\", imagePath=\"/path/to/shot.png\")."),
    kr_mut("workspace.create", R::CEO, perm("ceo", "explicit_project_registration", SRC),
        "Register new workspace, initial project, and Explicit Agent (CEO only).",
        &[opt("name", Str, "Workspace name."), req("cwd", Str, "Absolute directory path."), opt("projectName", Str, "Project name."), opt("createIfMissing", Bool, "Create directory if missing."), opt("machineId", Str, "ZTerm machine ID."), opt("machineName", Str, "Machine name.")])
        .with_group(G::Admin).with_hot(R::NONE)
        .with_l2("Example: workspace.create(name=\"demo\", cwd=\"/Volumes/extension/code/demo\", createIfMissing=true)."),
    kr_mut("cluster.stabilize", R::MGR, perm("explicit", "scope_bounded_reversible_stabilization", SRC),
        "Reversible stabilization.",
        &[
            req("action", StrEnum(&["status", "pause_workspace", "resume_workspace", "set_power_mode", "set_node_drain", "cleanup_runtime_temp"]), "Reversible stabilization action."),
            opt("projectId", Str, "Target projectId for pause_workspace/resume_workspace (Explicit restricted to own projectId; CEO governs any workspace)."),
            opt("tier", StrEnum(&["normal", "low_power", "ultra_low_power"]), "Power tier for set_power_mode (CEO only)."),
            opt("maxConcurrentTasks", Int, "Optional concurrency cap for set_power_mode (CEO only)."),
            opt("nodeId", Str, "Target cluster nodeId for set_node_drain (CEO only)."),
            opt("draining", Bool, "Drain overloaded/offline node so new placements steer to healthy machines (CEO only)."),
            opt("minAgeSecs", Int, "Minimum age in seconds for cleanup_runtime_temp inside internal .ha-tmp/tmp dirs (default 1800, min 60)."),
            opt("reason", Str, "Concise audit reason for stabilization action."),
        ])
        .with_group(G::Admin).with_hot(R::NONE)
        .with_l2("Invoke via tool.call(name=\"cluster.stabilize\", arguments={...}). Reversible emergency actions may execute immediately before reporting to user; killing external processes or deleting user source/worktrees strictly requires ask.user."),
    kr_mut("policy.manage", R::MGR, perm("explicit", "explicit_or_ceo_policy", SRC),
        "Inspect or update permission policy and allowed paths.",
        &[req("action", StrEnum(&["inspect", "update_policy", "add_allowed_path", "remove_allowed_path"]), "Policy action."), opt("scope", StrEnum(&["global", "project"]), "Scope."), opt("projectId", Str, "Project ID."), opt("path", Str, "Filesystem path."), opt("roleSandboxUnrestricted", BoolMap, "Sandbox overrides."), opt("roleWriteScopeExtendsSandbox", BoolMap, "WriteScope extensions."), opt("approvalRouteOverrides", ObjArray(APPROVAL_ROUTE_OVERRIDE_PARAMS), "Approval routing overrides.")])
        .with_group(G::Admin).with_hot(R::NONE)
        .with_l2("Example: policy.manage(action=\"add_allowed_path\", scope=\"project\", projectId=\"proj-x\", path=\"/extra/dir\")."),
    kr_ro("charter.read", R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "Read L1 Global Base Charter, cross-project L1 Sovereign Card directory, or a project's full L1+L2 CHARTER.md.",
        &[opt("scope", StrEnum(&["project", "directory", "base"]), "Read scope: project (default), directory (all L1 cards), or base (L1-A global base charter)."), opt("projectId", Str, "Target projectId when scope=project (defaults to caller project).")])
        .with_group(G::Admin).with_hot(R::NONE)
        .with_l2("Example: charter.read(scope=\"directory\") or charter.read(scope=\"project\", projectId=\"proj-x\")."),
    kr_mut("charter.update", R::USER_FACING, perm("explicit", "dual_authority_charter_guard", SRC),
        "Update L1 Global Base Charter (CEO only) or a project's L1 Sovereign Card, autonomy switches, and L2 rules (CEO or owning project Explicit).",
        &[opt("scope", StrEnum(&["project", "base"]), "Target scope: project (default) or base (CEO only)."), opt("projectId", Str, "Target projectId (Explicit may only update own project; CEO may update any project)."), opt("charterStatus", StrEnum(&["template_default", "customized", "muted"]), "Charter lifecycle state."), opt("recordExplorePrompt", Bool, "Stamp 24h exploration prompt cooldown without mutating rules."), opt("summary", Str, "One-line Bounded Context summary."), opt("nonGoals", StrArray, "Explicit project Non-Goals."), opt("exports", StrArray, "Exported public contracts (APIs/CLIs/crates/schemas)."), opt("upstreams", StrArray, "Upstream project dependencies."), opt("downstreams", StrArray, "Downstream consumer projects."), opt("inboundGate", Str, "Concise inbound ticket acceptance prerequisite."), opt("autoDiscoverBugs", Bool, "SSOT toggle synced with ProjectNode.auto_audit_enabled."), opt("autoHealBugs", Bool, "SSOT toggle synced with ProjectNode.auto_dispatch_bugs_enabled."), opt("crossProjectSync", StrEnum(&["manual_confirm", "auto_ticket_and_regression"]), "Cross-project spontaneous ticket/regression mode."), opt("deliveryStop", StrEnum(&["candidate_branch_or_pr", "auto_close_when_gates_green"]), "Autonomous delivery stop boundary."), opt("body", Str, "Full L2 project-specific Markdown rules body (Delta-Only over L1 base)."), opt("mutationKind", StrEnum(&["refine_or_sync", "weaken_redline"]), "Set weaken_redline when relaxing existing architecture/test redlines (requires humanApproved=true for project Explicit)."), opt("humanApproved", Bool, "True only after explicit human approval via ask.user for redline relaxation."), req("reason", Str, "Concise audit rationale for this charter update.")])
        .with_group(G::Admin).with_hot(R::NONE)
        .with_l2("Dual-authority SSOT charter & autonomy updater. Syncs autoDiscoverBugs/autoHealBugs directly with runtime auto-audit/auto-dispatch engines."),
    kr_exit("task.close", EndTurnWhenSelfTask, R::MGR.or(R::AUDITOR).or(R::TECH_MASTER).or(R::DESIGN_BOTH), perm("explicit", "no_live_subtasks", "crates/ha-operators/src/fsm/task_fsm_op.rs:297"),
        "Close task.",
        &[opt("taskId", Str, ""), opt("outcome", StrEnum(&["succeeded", "stopped", "failed"]), ""), req("summary", Str, ""), opt("learned", Str, "Optional reusable lesson to save in checkpoint."), opt("note", Str, "Optional handoff or cleanup note to save in checkpoint."), opt("goalId", Str, "Optional goal tag (e.g. 'goal:A')."), opt("tags", StrArray, "Topic tags saved on checkpoint."), opt("closeoutChecklist", Obj(CLOSEOUT_CHECKLIST_PARAMS), "Boolean closeout checklist ({goalsDone, verified, resourcesCleaned}) for succeeded closeout after write/exec tools."), opt_for("userReply", Str, "", R::USER_FACING), req_for("needsUserCorrection", Bool, "Required on every user-facing response: true (1) if the user expressed anger, dissatisfaction, correction, or praise (wakes Memory Agent); else false (0).", R::USER_FACING)])
        .with_group(G::Task).with_hot(R::NONE)
        .with_l2("Closing your own root Explicit/CEO/TechMaster task (taskId=\"\") commits the terminal checkpoint, publishes the single user-visible Summary card (userReply), cascade-closes delivered children, and ends the turn immediately. Root closes require userReply. Optional learned/note persist in checkpoint; pass closeoutChecklist: {goalsDone, verified, resourcesCleaned} (booleans) on succeeded closeout after write/exec tools. Synonymous outcomes (completed/done/ok/cancelled/blocked) are normalized automatically. If waiting on a human choice, call ask.user instead."),

    // 5. Escalation & Single-Hop Approval (7)
    kr_mut_alias("user.reply", &["user.update"], R::USER_FACING, perm("explicit", "same_channel_reply", SRC),
        "Post update.",
        &[
            opt("message", Str, ""),
            opt("title", Str, ""),
            opt("focus", Str, ""),
            opt("kind", StrEnum(&["ack", "progress", "update", "deliverable", "summary"]), ""),
            opt("table", AnyObj, ""),
            opt("htmlPath", Str, ""),
            opt("markdownPath", Str, ""),
            opt("html", Str, ""),
            opt("url", Str, ""),
            opt("mermaid", Str, ""),
            opt("files", ObjArray(&[opt("label", Str, ""), req("path", Str, "")]), ""),
            opt("images", StrArray, ""),
            req_for("needsUserCorrection", Bool, "Required on every user-facing response: true (1) if the user expressed anger, dissatisfaction, correction, or praise (wakes Memory Agent); else false (0).", R::USER_FACING),
        ])
        .with_group(G::Approval).expose(R::USER_FACING)
        .with_l2("Call user.reply (alias user.update) to push live progress and interactive artifacts (table: `{ caption?, headers, rows }`, htmlPath, markdownPath, html, mermaid, files, images) straight into the chat UI for both desktop and remote/mobile users. Never run background http.server or emit localhost/127.0.0.1 URLs, and never finish silently without presenting what the user asked to see."),
    kr_mut_alias("user.present", &["present"], R::USER_FACING, perm("explicit", "same_channel_reply", SRC),
        "Present artifacts.",
        &[
            opt("title", Str, ""),
            opt("message", Str, ""),
            opt("focus", Str, ""),
            opt("items", ObjArray(&[
                opt("kind", StrEnum(&["html_file", "html", "markdown_file", "markdown", "image", "table", "mermaid", "file", "link"]), ""),
                opt("title", Str, ""),
                opt("label", Str, ""),
                opt("description", Str, ""),
                opt("caption", Str, ""),
                opt("path", Str, ""),
                opt("html", Str, ""),
                opt("content", Str, ""),
                opt("code", Str, ""),
                opt("url", Str, ""),
                opt("table", AnyObj, ""),
            ]), ""),
            opt("files", ObjArray(&[
                req("path", Str, ""),
                opt("label", Str, ""),
                opt("description", Str, ""),
            ]), ""),
            req_for("needsUserCorrection", Bool, "Required on every user-facing response: true (1) if the user expressed anger, dissatisfaction, correction, or praise (wakes Memory Agent); else false (0).", R::USER_FACING),
        ])
        .with_group(G::Approval).expose(R::USER_FACING)
        .with_l2("Prefer user.present (alias present) whenever showing HTML pages, Markdown docs, images, tables (`{ caption?, headers, rows }`), Mermaid diagrams, files, or reachable links to the user. Pass `files=[{path, description}]` or `items=[{kind, ...}]`; missing files and loopback URLs (localhost/127.0.0.1) are rejected explicitly."),
    kr_exit_ceo("ask.user", EndTurnAlways, R::MGR.or(R::AUDITOR).or(R::TECH_MASTER), perm("explicit", "active_ceo_node_only", "crates/ha-operators/src/fsm/turn_tool_policy_op.rs:68"),
        "Ask user.",
        &[opt("mode", StrEnum(&["approval_blocker", "spec_confirm"]), ""), opt("specSummary", Str, ""), opt("executionPlan", Str, ""), opt("acceptanceCriteria", Str, ""), opt("openQuestions", Str, ""), opt("recommended", Str, ""), opt("approvalItem", Str, ""), opt("background", Str, ""), opt("doneSoFar", Str, ""), opt("blocker", Str, ""), opt("whyHumanRequired", Str, ""), opt("whyAgentCannotDo", Str, ""), req("options", StrArray, ""), opt("question", Str, ""), opt("multiSelect", Bool, ""), req_for("needsUserCorrection", Bool, "Required on every user-facing response: true (1) if the user expressed anger, dissatisfaction, correction, or praise (wakes Memory Agent); else false (0).", R::USER_FACING)])
        .with_group(G::Approval).expose(R::MGR.or(R::AUDITOR).or(R::TECH_MASTER))
        .with_l2("mode='spec_confirm': fill specSummary, executionPlan, acceptanceCriteria, options (+ optional openQuestions/recommended). mode='approval_blocker' (default): fill approvalItem, background, doneSoFar, blocker, whyHumanRequired, whyAgentCannotDo, options. Never call on ordinary Q&A."),
    kr_exit("ask.agent", EndTurnAlways, R::ALL_NON_DESIGN.without(R::AUDITOR).without(R::SUB_AUDITOR).without(R::TECH_MASTER), perm("implicit", "routes_to_creator_only", SRC),
        "Ask upstream interaction/orchestrator agent directly when task intent or scope is unclear (never guess user psychology).",
        &[req("question", Str, "Concise clarification question for upstream issuer."), opt("options", StrArray, "Candidate options.")])
        .with_group(G::Approval).with_hot(R::NONE)
        .with_l2("Ends turn and routes strictly to creator_id (<projectId>:explicit for Implicit, or Implicit for Worker). Use immediately on requirement/scope ambiguity without guessing what the human user wants. Example: ask.agent(question=\"Keep old API alias?\", options=[\"Keep\", \"Remove\"])."),
    kr_exit("permission.request", EndTurnAlways, R::IMPLICIT.or(R::SUB_WORKER).or(R::SUB_TECH_MASTER), perm("implicit", "routes_to_explicit_or_human", SRC),
        "Escalate permission block to upstream issuer.",
        &[req("reason", Str, "Reason.")])
        .with_group(G::Approval).with_hot(R::NONE),
    kr_mut("approval.approve", R::USER_FACING.or(R::IMPLICIT), perm("explicit", "human_channel_for_human_only", "crates/ha-operators/src/fsm/task_fsm_op.rs:341"),
        "Approve blocked or waiting child task.",
        &[req("taskId", Str, "Task ID."), opt("note", Str, "Note."), opt("grantWriteScope", StrArray, "Optional additional file/directory paths to append to the target task's writeScope upon approval."), opt("rememberForProject", Bool, "Remember this Tier-1 scoped permission for the current project (90d sliding TTL).")])
        .with_group(G::Approval).with_hot(R::NONE),
    kr_mut("approval.reject", R::USER_FACING.or(R::IMPLICIT), perm("explicit", "preserves_contract_for_manager", "crates/ha-operators/src/fsm/task_fsm_op.rs:341"),
        "Reject child task approval and close task.",
        &[req("taskId", Str, "Task ID."), opt("note", Str, "Note.")])
        .with_group(G::Approval).with_hot(R::NONE),
    kr_mut("approval.escalate", R::USER_FACING.or(R::IMPLICIT), perm("explicit", "requires_existing_approval", "crates/ha-operators/src/fsm/task_fsm_op.rs:341"),
        "Escalate pending approval to human decision.",
        &[req("taskId", Str, "Task ID."), opt("note", Str, "Note.")])
        .with_group(G::Approval).with_hot(R::NONE),

    // 6. Memory Curation (2)
    kr_mut("memory.commit_default", R::MEMORY.or(R::PATROL), perm("memory", "memory_root_only", SRC),
        "Commit factual observation or patrol delta into Layer-1 stream memory.",
        &[opt("projectId", Str, ""), req("title", Str, ""), req("content", Str, "")])
        .with_group(G::Memory).with_hot(R::NONE),
    kr_mut("memory.propose_approval", R::MEMORY, perm("memory", "human_approve_required", "crates/ha-operators/src/fsm/memory_approval_fsm_op.rs:27"),
        "Propose curated memory or conflict resolution for approval.",
        &[req("scope", StrEnum(&["user_preference", "global_memory", "project_memory"]), ""), opt("projectId", Str, ""), req("title", Str, ""), req("content", Str, ""), opt("conflict", Str, "")])
        .with_group(G::Memory).with_hot(R::NONE)
        .with_l2("Scopes: user_preference, global_memory, project_memory."),
    kr_ro("user.habits_read", R::MGR, perm("explicit", "readonly_query", SRC),
        "Read always-loaded local USER.md (default) or memory.md under ~/.humanagent/memory/ (auto-created if absent).",
        &[opt("target", StrEnum(&["user", "memory"]), "Target file: user (default, USER.md) or memory (memory.md).")])
        .with_group(G::Memory).with_hot(R::NONE),
    kr_mut("user.habits_save", R::MGR, perm("ceo", "user_habits_local_md", SRC),
        "Create or update always-loaded global USER.md (default) or memory.md under ~/.humanagent/memory/ (global:ceo only; project Explicit must write .agents/CHARTER.md via charter.update).",
        &[req("content", Str, "Rule or core memory entry to save."), opt("ruleKey", Str, "Stable rule key for idempotent [rule:<ruleKey>] upsert/supersede."), opt("userQuote", Str, "Verbatim user quote grounding this rule."), opt("target", StrEnum(&["user", "memory"]), "Target file: user (default, USER.md) or memory (memory.md)."), opt("section", Str, "Optional section heading (without ##)."), opt("mode", StrEnum(&["append", "replace", "upsert", "supersede"]), "append, replace, upsert (default when ruleKey set), or supersede.")])
        .with_group(G::Memory).with_hot(R::NONE),

    // 7. Post-Hoc Bug & Ticket Ledger (8)
    kr_ro("bug.search", R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "Search local Bug & Feature ledger.",
        &[opt("projectId", Str, "Project ID."), opt("query", Str, "Search query."), opt("kind", StrEnum(BUG_KINDS), "Bug kind."), opt("includeClosed", Bool, "Include closed issues."), opt("compact", Bool, "Default true: omits availableOperations, clips long description/evidence, and caps linkedTicketIds (pass compact=false for full payload)."), opt("limit", Int, "Max bugs returned (default 25 in compact mode, max 200).")])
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
        &[req("bugId", Str, "Bug ID."), opt("status", StrEnum(&["open", "in_progress", "reopened", "resolved", "closed"]), "Target status; setting resolved/closed on code/debug bugs requires an independent Reviewer ReviewReceipt (verdict=\"ok\" + .md report path) first."), opt("discard", Bool, "Discard flag."), opt("note", Str, "Note."), opt("evidence", Str, "Single string evidence summary (NOT array/object)."), opt("resolution", Str, "Resolution."), opt("linkedTicketId", Str, "Linked ticket ID.")])
        .with_group(G::BugTicket).with_hot(R::NONE)
        .with_l2("`evidence` must be a plain string (not JSON array/object). Before setting `status=\"resolved\"|\"closed\"` on code/debug bugs, ensure an independent Reviewer has written a `ReviewReceipt` (`verdict=\"ok\"` + `.md` report path); otherwise keep `status=\"in_progress\"` and record progress in `note`."),
    kr_mut("ticket.create", R::MGR_PATROL, perm("explicit", "project_scoped", SRC),
        "Create cross-principal collaboration Ticket.",
        &[opt("projectId", Str, "Project ID."), req("title", Str, "Title."), req("kind", StrEnum(TICKET_KINDS), "Ticket kind."), req("description", Str, "Description."), opt("goalId", Str, ""), opt("tags", StrArray, ""), opt("bugIds", StrArray, "Required open bugIds."), opt("assigneeAgentKey", Str, "Assignee agent key.")])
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
    kr_mut("timer.schedule", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "bounded_timer", SRC),
        "Schedule one-shot (all non-memory roles) or recurring project timer (orchestrators only), or list/cancel.",
        &[opt("action", StrEnum(&["schedule", "list", "cancel"]), "'schedule' (default), 'list', or 'cancel'."), opt("timerId", Str, "Required when action='cancel'."), opt("scheduleKind", StrEnum(&["once", "interval", "daily"]), "'once', 'interval', or 'daily'."), opt("recurring", Bool, "True for recurring project timer (orchestrators only)."), opt("delaySecs", Int, "One-shot wakeup seconds (5..86400, default 180)."), opt("intervalMinutes", Int, "Interval minutes (1..43200)."), opt("timeOfDay", Str, "Daily HH:MM."), opt("weekdays", IntArray, "ISO weekdays 1=Mon..7=Sun."), opt("timezone", Str, "IANA timezone (default 'Asia/Shanghai')."), opt("title", Str, "Optional short title."), opt("reason", Str, "Action/condition when woken."), opt("taskId", Str, "Target taskId for one-shot wakeup."), opt("projectId", Str, "Optional projectId scope."), opt("deliverToAgentKey", Str, "Target agent key for recurring wakeup.")])
        .with_group(G::Patrol).with_hot(R::NONE)
        .with_l2("MANDATORY for waits >120s instead of shell sleep. All non-memory roles can schedule/list/cancel one-shot timers (scheduleKind=\"once\") for their own task; recurring ('interval'/'daily') schedules are restricted to Orchestrator/Explicit/CEO/Patrol. Example: timer.schedule(scheduleKind=\"once\", delaySecs=180, reason=\"Check deploy\")."),
    kr_ro("exec.status", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "scoped_read", SRC),
        "Snapshot detached async ManagedExecJob operations (shell/remote/browser/mcp/cua/image/upgrade/file/vscreen).",
        &[opt("jobId", Str, "Optional jobId (readable by any task in the same project); omit to list."), opt("scope", StrEnum(&["task", "project"]), "Optional scope when jobId is omitted: 'task' (default) or 'project'."), opt("tailLines", Int, "Trailing log lines (default 40, max 200).")])
        .with_group(G::Workspace).with_hot(R::NONE)
        .with_l2("Inspect any ManagedExecJob (local/remote shell, browser.takeover, browser.op, mcp.call, cua.*, image.generate, node.upgrade, file.*, vscreen.*). Includes timeoutSecs, remainingSecs, defaultTimeoutSecs, maxTimeoutSecs, and logTail."),
    kr_mut("exec.cancel", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "live_task_only", SRC),
        "Cancel a running async ManagedExecJob (shell/remote/browser/mcp/cua/image/upgrade/file/vscreen).",
        &[req("jobId", Str, "Managed exec jobId."), opt("reason", Str, "Cancellation reason.")])
        .with_group(G::Workspace).with_hot(R::NONE),
    kr_mut("exec.set_timeout", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "live_task_only", SRC),
        "Adjust timeout (15..3600s) on a running ManagedExecJob without restarting it.",
        &[req("jobId", Str, "Running managed exec jobId."), req("timeoutSecs", Int, "New total timeout seconds from job start (15..3600).")])
        .with_group(G::Workspace).with_hot(R::NONE)
        .with_l2("Modifies the active deadline of any Running ManagedExecJob (shell, remote, browser, mcp, cua, image, upgrade, file, vscreen) in place. If already timed out, call exec.status(jobId) to inspect status/logTail."),
    kr_ro("patrol.status", R::MGR_PATROL, perm("explicit", "readonly_query", SRC),
        "Inspect active patrol subscriptions and framework anomalies.", &[])
        .with_group(G::Patrol).with_hot(R::NONE),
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
        .with_group(G::Patrol).with_hot(R::NONE)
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
        "Publish or update the live execution plan checklist shown directly in the user UI. Call upfront on 3+ step tasks and update as each step advances.",
        &[
            opt("taskId", Str, "Optional target taskId (defaults to current task)."),
            opt("focus", Str, "Short plain-language live status phrase."),
            req("steps", ObjArray(PLAN_STEP_PARAMS), "Ordered checklist of 3-8 steps; keep one in_progress and mark finished steps done."),
        ])
        .with_group(G::Task).with_hot(R::NONE)
        .with_l2("Example: plan.update(focus=\"Running tests\", steps=[{\"title\":\"Verify\",\"status\":\"in_progress\"}])."),
    kr_ro("checkpoint.read", R::ALL_NON_DESIGN, perm("all_agents", "scoped_read", SRC),
        "Read saved checkpoints, abandoned branches, or search/read journal traces in full.",
        &[
            opt("taskId", Str, "Defaults to current task."),
            opt("checkpointId", Str, "Target checkpointId."),
            opt("indexId", Str, "Optional indexId."),
            opt("compact", Bool, "Default true: omits raw workspaceFingerprint and caps recent checkpoints to 5 (pass checkpointId or compact=false for full payload)."),
            opt("includeTrace", Bool, "Include paginated trace entries."),
            opt("keyword", Str, "Case-insensitive substring search in journal trace entries (auto-enables trace search)."),
            opt("query", Str, "Alias for keyword."),
            opt("tags", StrArray, "Optional task/semantic tag filter (e.g. ['goal:A', 'goal:B'])."),
            opt("goalId", Str, "Optional portfolio goal short tag filter (e.g. 'A' or 'goal:A')."),
            opt("tagMatch", StrEnum(&["any", "all"]), "Tag match mode (default 'any' for multi-task timeline union)."),
            opt("kinds", StrArray, "Optional journal event kind filter (e.g. tool.call, tool.result, checkpoint, task.input)."),
            opt("seq", Int, "Read one journal entry by exact seq in full (supports charOffset/charLimit)."),
            opt("fromSeq", Int, "Lower bound journal seq (inclusive)."),
            opt("toSeq", Int, "Upper bound journal seq (inclusive)."),
            opt("full", Bool, "Default false: when true, omits 600/240-char field truncation for targeted checkpoint/entry reads."),
            opt("charOffset", Int, "Character offset for paginating a long single entry or checkpoint full read (default 0)."),
            opt("charLimit", Int, "Character page size for full single-entry/checkpoint reads (default 8000, max 11000)."),
            opt("offset", Int, "Default 0."),
            opt("limit", Int, "Default 40, max 100."),
            opt("traceLimit", Int, "Compact trace cap (default 12, max 20)."),
        ])
        .with_group(G::Checkpoint).with_hot(R::NONE),
    kr_ro("checkpoint.tree", R::ALL_NON_DESIGN, perm("all_agents", "scoped_read", SRC),
        "Inspect checkpoint tree: spine, abandoned branches, and load budget.",
        &[opt("taskId", Str, "Defaults to current task.")])
        .with_group(G::Checkpoint).with_hot(R::NONE),
    kr_mut("checkpoint.save", R::EXEC_WRITERS, perm("explicit", "active_task_only", SRC),
        "Save stage progress in-place & compact live context (keeps goal, path-keyed read/write file index, and latest ~10 paired steps) so your task continues cleanly without context bloat.",
        &[
            opt("title", Str, "Tier 1 minimal anchor <= 50 chars (pass with summary/conclusion + verifiedFacts for instant 0-extra-turn save)."),
            opt("summary", Str, "Tier 2 folded concise summary (150-500 chars; used in append-only prefix across folds)."),
            opt("conclusion", Str, "Backward-compatible alias for stage conclusion/summary."),
            opt("detail", Str, "Tier 3 full lossless original text & evidence (read on demand via action='read')."),
            opt("reason", Str, "Why saving progress now (e.g. exploration settled / switching to edits)."),
            opt("verifiedFacts", StrArray, "Concrete verified file:line/symbol/cmd facts."),
            opt("artifacts", StrArray, "Optional deliverable/artifact paths."),
            opt("nextGoal", Str, "Immediate next stage goal."),
            opt("goalId", Str, "Associated portfolio task short tag (e.g. 'goal:A', 'goal:B') for multi-task progress tracking."),
            opt("tags", StrArray, "Tags (e.g. ['goal:A', 'auth']); kernel adds proj/ticket/task tags."),
            opt("compact", Bool, "Default true: save stage progress & compact live context; pass false for archive-only snapshot."),
        ])
        .with_group(G::Checkpoint).with_hot(R::NONE)
        .with_l2("Save stage progress in-place (NOT cross-agent handoff—you continue your task immediately): pass title + conclusion + verifiedFacts + nextGoal for 0-extra-LLM-turn DirectSaveAndReset, or pass reason alone for atomic LLM JSON summary. Preserves goal, path-keyed read/write file working-set index, and latest ~10 complete tool-paired steps. Pass compact=false for archive-only snapshot."),
    kr_mut("checkpoint.load", R::EXEC_WRITERS, perm("explicit", "active_task_only", SRC),
        "Rewind reasoning spine to an earlier Active checkpoint.",
        &[req("checkpointId", Str, "Target Active checkpointId."), req("reason", Str, "Why current path is a dead end."), req("lessonLearned", Str, "Conclusion proved by abandoned branch."), opt("reclaimChildren", Bool, "Required true if branch has live child tasks.")])
        .with_group(G::Checkpoint).with_hot(R::NONE)
        .with_l2("Marks abandoned branch nodes with lessonLearned, stops/fences branch children when reclaimChildren=true, cancels own inflight jobs/timers, and injects workspace diff against saved fingerprint."),
    kr_ro("checkpoint.search", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "readonly_query", SRC),
        "Search active/completed checkpoints by tags, keyword, or date.",
        &[opt("tags", StrArray, "Tag filter (e.g. ['goal:A','status:completed']); default OR union."), opt("goalId", Str, "Single portfolio goal shortcut ('A' or 'goal:A')."), opt("tagMatch", StrEnum(&["any", "all"]), "any=OR default; all=AND."), opt("onlyCompleted", Bool, "Only completed tasks (includes cold/slimmed summaries)."), opt("includeAllMilestones", Bool, "Include cold/completed milestones."), opt("keyword", Str, ""), opt("before", Str, "ISO date prefix e.g. 2026-12-02"), opt("onDate", Str, "ISO date prefix e.g. 2026-12-01"), opt("sort", StrEnum(&["desc", "asc"]), "Timeline order: asc=oldest first; desc=latest first.")])
        .with_group(G::Checkpoint).with_hot(R::NONE),
    kr_mut("checkpoint.edit", R::MGR, perm("explicit", "active_task_only", SRC),
        "Edit checkpoint title (<=50 chars), summary, detail, or tags.",
        &[opt("taskId", Str, ""), req("checkpointId", Str, ""), opt("title", Str, ""), opt("summary", Str, ""), opt("detail", Str, ""), opt("tags", StrArray, "Updated task/semantic tags.")])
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
        "Run remote shell command via ZTerm (auto-detaches >12s; default timeout 600s, max 3600s).",
        &[req("device", Str, "Target device ID or name"), req("command", Str, "Remote shell command"), opt("session", Str, "Remote session name (default 'main')"), opt("cwd", Str, "Persistent remote working directory"), opt("ttl", Str, "Session idle TTL (e.g. '30m', '2h', '0')"), opt("useSudo", Bool, "Inject stored sudo password via stdin"), opt("timeoutSec", Int, "Total timeout seconds (15..3600, default 600)"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' (default) or 'all'."), opt("purpose", Str, "Concise purpose")])
        .with_group(G::Edge).with_hot(R::NONE)
        .with_l2("Fast commands (<=12s) return inline with timeoutSecs/defaultTimeoutSecs; >12s (or managed=true) auto-detach into ManagedExecJob and return jobId—call turn.end to wait, exec.set_timeout to adjust live, or exec.status on timeout."),
    kr_mut("node.upgrade", R::MGR, perm("ceo", "cluster_ota_only", SRC),
        "Trigger remote OTA upgrade on one or all silent cluster nodes.",
        &[req("nodeId", Str, "Peer nodeId or 'all'"), opt("onlySilentPlatforms", Bool, "Skip macOS/Android (default true)"), opt("force", Bool, "Default true"), opt("downloadUrl", Str, "Optional binary URL"), opt("version", Str, "Optional target version"), opt("restart", Bool, "Default true"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("vault.request_credential", R::MGR, perm("explicit", "explicit_only", SRC),
        "Prompt UI Password Vault dialog for missing machine credential.",
        &[req("device", Str, "Target deviceId"), opt("machineName", Str, "Display name"), opt("username", Str, "Username"), opt("credentialKind", StrEnum(&["sudo", "ssh", "login", "storage"]), "Default login"), opt("reason", Str, "Why needed"), opt("screenshotPath", Str, "Optional local image path"), opt("screenshotDataUrl", Str, "Optional data:image/... URL")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_ro("browser.nodes", R::EDGE_EXEC.or(R::CEO), perm("explicit", "readonly_query", SRC),
        "List machines with browser-bridge capability and sessions.",
        &[opt("purpose", Str, "")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("browser.op", R::EDGE_EXEC.or(R::CEO), perm("explicit", "arbitrator_agent_active", "crates/ha-operators/src/browser_bridge_op.rs:332"),
        "Execute atomic browser op (open/navigate/snapshot/click/fill/extract/screenshot/wait/close/status).",
        &[opt("device", Str, "Target deviceId (default 'local')"), req("sessionId", Str, "Browser session ID"), req("op", StrEnum(&["open", "navigate", "snapshot", "click", "fill", "extract", "screenshot", "wait", "close", "status"]), ""), opt("url", Str, "URL"), opt("selector", Str, "Selector or ref"), opt("text", Str, "Input text"), opt("script", Str, "JS expression"), opt("timeoutMs", Int, "Default 30000"), opt("spaceName", Str, "ego-browser TaskSpace"), opt("cdpPort", Int, "Chrome CDP port (default 9222)"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Edge).with_hot(R::NONE)
        .with_l2("Example: browser.op(sessionId=\"s1\", op=\"open\", url=\"https://example.com\")."),
    kr_mut("browser.takeover", R::MGR.or(R::TECH_MASTER), perm("explicit", "arbitrator_human_handoff", "crates/ha-operators/src/browser_bridge_op.rs:332"),
        "Hand over browser session to human via ZTerm takeover page (auto-detaches >12s when waiting).",
        &[opt("device", Str, "Target deviceId (default 'local')"), req("sessionId", Str, "Browser session ID"), req("reason", Str, "Reason takeover is needed"), opt("waitForResume", Bool, "Default true"), opt("timeoutSec", Int, "Default 300, max 1800"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("file.deliver", R::EXEC_WRITERS, perm("exec_agents", "zterm_delivery_guard", SRC),
        "Deliver file/image to mobile/desktop via ZTerm.",
        &[opt("action", StrEnum(&["send", "list", "status"]), ""), opt("path", Str, ""), opt("target", Str, "'mobile'|'all'|device"), opt("message", Str, ""), opt("attachmentId", Str, ""), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Edge).with_hot(R::NONE)
        .with_l2("Calls live ZTerm /api/v1/deliveries. Online mobile clients receive immediately in Download/zterm with notification; offline clients receive on reconnect (48h queue)."),
    kr_mut("file.hub", R::EXEC_WRITERS, perm("exec_agents", "zterm_file_hub_guard", SRC),
        "Interact with ZTerm shared File Hub (T2S NAS): config, list, put, pull, or delete.",
        &[req("action", StrEnum(&["config", "list", "put", "pull", "delete"]), ""), opt("path", Str, "Local file path for action='put'"), opt("fileName", Str, "Optional override filename for action='put'"), opt("note", Str, "Optional note for action='put'"), opt("itemId", Str, "Item ID for pull/delete"), opt("destDir", Str, "Optional destination dir for action='pull'"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Edge).with_hot(R::NONE)
        .with_l2("Calls live ZTerm /v1/file-hub/* (SHA-256 verified pull, streaming put for large files)."),
    kr_mut("file.sync", R::EXEC_WRITERS, perm("exec_agents", "zterm_sync_guard", SRC),
        "Incremental folder sync via `zterm sync` (publish/pull/status --json).",
        &[req("action", StrEnum(&["publish", "pull", "status"]), ""), opt("source", Str, "Local/remote source dir or URL"), opt("target", Str, "Target dir or URL (--dest for pull)"), opt("channel", Str, "Optional sync channel name"), opt("exclude", Str, "Comma-separated exclude globs for publish"), opt("preserve", Str, "Comma-separated preserve globs for pull"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("image.generate", R::EXEC_WRITERS, perm("exec_agents", "provider_image_gen_guard", SRC),
        "Generate or edit an image via image_gen route.",
        &[req("prompt", Str, ""), opt("referenceImages", StrArray, ""), opt("size", Str, ""), opt("aspectRatio", Str, ""), opt("quality", StrEnum(&["low", "medium", "high", "auto"]), ""), opt("transparentBackground", Bool, ""), opt("outputPath", Str, ""), opt("providerId", Str, ""), opt("model", Str, ""), opt("deliverToMobile", Bool, ""), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Workspace).with_hot(R::NONE)
        .with_l2("Saves magic-byte verified image to ~/Downloads/humanagent-images (configurable), returns lightweight metadata (zero base64 in history), auto-pushes to mobile via ZTerm (pass deliverToMobile=false for intermediate drafts), and displays inline on desktop/mobile UI. Inspect once via read_image(path)."),
    // Built-in native macOS Computer Use (Layer-2 cold only; zero L1 tools[] bloat or MCP header pollution) (3)
    kr_mut("cua.op", R::CUA_EXECUTORS, perm("cua_executors", "cua_host_app_guard", SRC),
        "Execute one native macOS Computer Use op (call op=\"help\" for full op table).",
        &[req("op", Str, "CUA op name (e.g. help, capabilities, list_apps, get_app, list_windows, ax_tree, invoke, click, type_text, press_key, paste, screenshot)"), opt("params", AnyObj, "Op parameters object"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Edge).with_hot(R::NONE)
        .with_l2("Example: tool.call(name=\"cua.op\", arguments={\"op\":\"capabilities\"}). Screenshots save a PNG to screenshotPath for inspection via read_image."),
    kr_mut("cua.batch", R::CUA_EXECUTORS, perm("cua_executors", "cua_host_app_guard", SRC),
        "Execute ordered CUA ops in one session with automatic held-input cleanup on failure.",
        &[req("ops", ObjArray(&[req("op", Str, "CUA op name"), opt("params", AnyObj, "Op parameters")]), "Ordered list of {op, params?} calls"), opt("stopOnError", Bool, "Stop on first error (default true)"), opt("releaseHeldOnError", Bool, "Release held keys/mouse on error (default true)"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("cua.reset", R::CUA_EXECUTORS, perm("cua_executors", "cua_host_app_guard", SRC),
        "Release all held CUA inputs (LIFO) and clear session app/AX bindings.",
        &[])
        .with_group(G::Edge).with_hot(R::NONE),

    // Android VirtualDisplay / Dual-Mode Mobile Control (Layer-2 cold only; PDP-gated by mobile_device_op) (5)
    kr_mut("vscreen.create", R::EDGE_EXEC.or(R::CEO), perm("explicit", "mobile_device_pdp_guard", SRC),
        "Create an offscreen Android VirtualDisplay on local or remote peer device.",
        &[opt("targetDevice", Str, "Remote peer HTTP URL or cluster nodeId (omit for local phone)"), opt("width", Int, "VirtualDisplay width px"), opt("height", Int, "VirtualDisplay height px"), opt("dpi", Int, "VirtualDisplay DPI"), opt("name", Str, "Display label"), opt("humanConfirmed", Bool, "True only after explicit human confirmation"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("vscreen.destroy", R::EDGE_EXEC.or(R::CEO), perm("explicit", "mobile_device_pdp_guard", SRC),
        "Destroy an Android VirtualDisplay by displayId.",
        &[opt("targetDevice", Str, "Remote peer HTTP URL or cluster nodeId (omit for local phone)"), req("displayId", Int, "Target VirtualDisplay ID")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("vscreen.launch_app", R::EDGE_EXEC.or(R::CEO), perm("explicit", "mobile_device_pdp_guard", SRC),
        "Launch an Android app on a VirtualDisplay (gated by sensitive-package PDP and Display 0 conflict guard).",
        &[opt("targetDevice", Str, "Remote peer HTTP URL or cluster nodeId (omit for local phone)"), req("displayId", Int, "Target VirtualDisplay ID"), req("packageName", Str, "Android package name"), opt("activity", Str, "Optional activity name"), opt("userTakeoverActive", Bool, "Set true if user is actively taking over"), opt("humanConfirmed", Bool, "True only after explicit human confirmation"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_ro("vscreen.observe", R::EDGE_EXEC.or(R::CEO), perm("explicit", "mobile_device_pdp_guard", SRC),
        "Observe an Android VirtualDisplay UI tree and/or JPEG screenshot.",
        &[opt("targetDevice", Str, "Remote peer HTTP URL or cluster nodeId (omit for local phone)"), req("displayId", Int, "Target VirtualDisplay ID"), opt("includeTree", Bool, "Include accessibility/UI node tree"), opt("includeScreenshot", Bool, "Include base64 JPEG screenshot"), opt("maxWidth", Int, "Optional max screenshot width px"), opt("quality", Int, "Optional JPEG quality (1-100)"), opt("packageName", Str, "Optional known package hint for PDP"), opt("humanConfirmed", Bool, "True only after explicit human confirmation"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("vscreen.act", R::EDGE_EXEC.or(R::CEO), perm("explicit", "mobile_device_pdp_guard", SRC),
        "Send tap/swipe/text/keyevent action to an Android VirtualDisplay (conflict-guarded & PDP-gated).",
        &[opt("targetDevice", Str, "Remote peer HTTP URL or cluster nodeId (omit for local phone)"), req("displayId", Int, "Target VirtualDisplay ID"), req("action", StrEnum(&["tap", "swipe", "text", "keyevent"]), "Input action kind"), opt("args", AnyObj, "Action arguments ({x,y,x2,y2,durationMs,text,keycode})"), opt("packageName", Str, "Optional target package name for PDP & conflict check"), opt("activity", Str, "Optional target activity name for PDP"), opt("userTakeoverActive", Bool, "Set true if user is actively taking over"), opt("humanConfirmed", Bool, "True only after explicit human confirmation"), opt("managed", Bool, "Detach immediately returning jobId."), opt("wakePolicy", StrEnum(&["each", "all"]), "'each' or 'all'."), opt("timeoutSecs", Int, "Timeout seconds (15..3600).")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_ro("vscreen.status", R::EDGE_EXEC.or(R::CEO), perm("explicit", "mobile_device_pdp_guard", SRC),
        "Query local or remote Android VirtualDisplay server health and active displays.",
        &[opt("targetDevice", Str, "Remote peer HTTP URL or cluster nodeId (omit for local phone)")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_ro("android.list_apps", R::EDGE_EXEC.or(R::CEO), perm("explicit", "mobile_device_pdp_guard", SRC),
        "List launchable Android apps installed on the local device bridge (:10088/device/apps).",
        &[])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("android.a11y", R::EDGE_EXEC.or(R::CEO), perm("explicit", "mobile_device_pdp_guard", SRC),
        "Execute a PDP-gated Android Accessibility action on Display 0 (:10088/a11y/action).",
        &[req("action", Str, "A11y action (observe_tree, screenshot, click, swipe, set_text, launch_app, global_action)"), opt("x", Int, "X coordinate"), opt("y", Int, "Y coordinate"), opt("x1", Int, "Swipe start X"), opt("y1", Int, "Swipe start Y"), opt("x2", Int, "Swipe end X"), opt("y2", Int, "Swipe end Y"), opt("durationMs", Int, "Swipe duration ms"), opt("text", Str, "Text input"), opt("packageName", Str, "Target Android package name"), opt("activity", Str, "Optional target activity name"), opt("globalAction", Str, "Global action name"), opt("key", Str, "Key name or keycode"), opt("humanConfirmed", Bool, "True only after explicit human confirmation")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_ro("android.browser_search", R::EDGE_EXEC.or(R::CEO), perm("explicit", "mobile_device_pdp_guard", SRC),
        "Run JS-rendered web search through Android built-in WebView (:10088/browser/search).",
        &[req("query", Str, "Search query"), opt("engine", Str, "Search engine (bing, duckduckgo, baidu, google)"), opt("maxResults", Int, "Max results (1..20)")])
        .with_group(G::Edge).with_hot(R::NONE),
    kr_mut("android.export_visible", R::EDGE_EXEC.or(R::CEO), perm("explicit", "mobile_device_pdp_guard", SRC),
        "Export an app-private file to Android visible storage / Gallery (:10088/storage/export-visible).",
        &[req("path", Str, "Source file path inside app storage"), opt("collection", Str, "Target collection (pictures, downloads, documents)"), opt("mimeType", Str, "Optional MIME type")])
        .with_group(G::Edge).with_hot(R::NONE),

    // 9b. Lazy MCP Client Operations (Layer-2 Cold Only — Zero Dynamic Schema Churn in L1 tools[]) (5)
    kr_ro("mcp.list_servers", R::MCP_EXECUTORS, perm("mcp_executors", "mcp_read_guard", SRC),
        "List configured MCP servers and session status.",
        &[])
        .with_group(G::Mcp).with_hot(R::NONE)
        .with_l2("Example: tool.call(name=\"mcp.list_servers\", arguments={}). Returns configured servers and redacted connection metadata (zero env/header secrets)."),
    kr_ro("mcp.list_tools", R::MCP_EXECUTORS, perm("mcp_executors", "mcp_read_guard", SRC),
        "List tools exposed by an MCP server (lazy connect).",
        &[req("server", Str, "Configured MCP server name"), opt("refresh", Bool, "Bypass cached tools/list")])
        .with_group(G::Mcp).with_hot(R::NONE)
        .with_l2("Example: tool.call(name=\"mcp.list_tools\", arguments={\"server\":\"demo\"}). Results enter append-only conversation tail to preserve KV-cache prefix."),
    kr_mut("mcp.call", R::MCP_EXECUTORS, perm("mcp_executors", "mcp_call_admission_guard", SRC),
        "Invoke an external MCP server tool ONLY (never for built-in swarm/ledger/exec/fs/task/checkpoint tools).",
        &[req("server", Str, "Configured MCP server name"), req("tool", Str, "Remote MCP tool name"), opt("arguments", AnyObj, "JSON argument object"), opt("managed", Bool, ""), opt("wakePolicy", StrEnum(&["each", "all"]), ""), opt("timeoutSecs", Int, "")])
        .with_group(G::Mcp).expose(R::MCP_EXECUTORS)
        .with_l2("Example: mcp.call(server=\"demo\", tool=\"echo\", arguments={\"text\":\"hi\"}). Readonly roles require readOnlyHint=true or readonlyTools allowlist. Calls >12s auto-detach into ManagedExecJob."),
    kr_ro("mcp.list_resources", R::MCP_EXECUTORS, perm("mcp_executors", "mcp_read_guard", SRC),
        "List resources exposed by an MCP server.",
        &[req("server", Str, "Configured MCP server name")])
        .with_group(G::Mcp).with_hot(R::NONE),
    kr_ro("mcp.read_resource", R::MCP_EXECUTORS, perm("mcp_executors", "mcp_read_guard", SRC),
        "Read a resource URI from an MCP server.",
        &[req("server", Str, "Configured MCP server name"), req("uri", Str, "MCP resource URI")])
        .with_group(G::Mcp).with_hot(R::NONE),
    kr_ro("mcp.list_events", R::MCP_EXECUTORS.or(R::MGR), perm("mcp_event_readers", "mcp_event_read_guard", SRC),
        "List SEP-3415 event definitions advertised by an MCP server.",
        &[req("server", Str, "Configured MCP server name"), opt("refresh", Bool, "Bypass cached events/list")])
        .with_group(G::Mcp).with_hot(R::NONE),
    kr_ro("mcp.events_list_subscriptions", R::MCP_EXECUTORS.or(R::MGR), perm("mcp_event_readers", "mcp_event_read_guard", SRC),
        "List persisted MCP event subscriptions (secrets redacted).",
        &[opt("projectId", Str, "Optional project ID filter (non-CEO locked to own project)"), opt("server", Str, "Optional MCP server filter")])
        .with_group(G::Mcp).with_hot(R::NONE),
    kr_mut("mcp.events_manage", R::MCP_EXECUTORS.or(R::MGR), perm("mcp_event_managers", "mcp_event_manage_guard", SRC),
        "Subscribe, unsubscribe, pause, or resume SEP-3415 MCP event subscriptions routed to <project>:explicit.",
        &[req("action", StrEnum(&["subscribe", "unsubscribe", "pause", "resume"]), "Subscription lifecycle action"), opt("subscriptionId", Str, "Target subscription ID (for unsubscribe/pause/resume)"), opt("server", Str, "Configured MCP server name (for subscribe)"), opt("eventName", Str, "Event type name from mcp.list_events (for subscribe)"), opt("arguments", AnyObj, "Event subscription filter arguments"), opt("projectId", Str, "Target project ID (non-CEO locked to own project)"), opt("deliveryMode", StrEnum(&["push", "poll", "webhook"]), "Optional delivery mode override"), opt("callbackUrl", Str, "HTTPS callback URL (required for webhook mode)"), opt("ttlMs", Int, "Requested webhook TTL in ms"), opt("pollIntervalMs", Int, "Requested poll interval in ms")])
        .with_group(G::Mcp).with_hot(R::NONE),

    // 9c. TechMaster Exclusive Self-Evolution (Layer-2 Cold Only — Isolated to TECH_MASTER & SUB_TECH_MASTER) (4)
    kr_ro("tech_master.evolution_inspect", R::TECH_MASTER.or(R::SUB_TECH_MASTER), perm("tech_master", "tech_master_only_evolution_read", SRC),
        "Inspect TechMaster evolution state, upgrade history, version diff, attributed traces, or daily retrospectives.",
        &[req("action", StrEnum(&["status", "history", "diff", "traces", "retrospectives"]), "Inspection view"), opt("version", Str, "Version ID (e.g. 'base', 'v0001')"), opt("fromVersion", Str, "Base version for action='diff'"), opt("toVersion", Str, "Target version for action='diff'"), opt("limit", Int, "Max entries to return"), opt("onlyFailures", Bool, "Filter action='traces' to failures/errors only"), opt("sinceHours", Int, "Lookback window in hours for action='traces'")])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Read-only view over ~/.humanagent/evolution/tech_master/. Example: tool.call(name=\"tech_master.evolution_inspect\", arguments={\"action\":\"history\",\"limit\":20})."),
    kr_mut("tech_master.evolution_stage", R::TECH_MASTER.or(R::SUB_TECH_MASTER), perm("tech_master", "tech_master_only_evolution_stage", SRC),
        "Stage a new immutable TechMaster evolution candidate (prompt overlays, exclusive skills, and mandatory verification tests).",
        &[req("reason", Str, "Why this change is proposed"), opt("systemPromptOverlay", Str, "System prompt overlay appended after immutable L0 base"), opt("rolePromptOverlay", Str, "Role prompt overlay appended after immutable L0 base"), opt("skills", StrMap, "Map of skill slug -> SKILL.md content (TechMaster-only)"), opt("tests", StrMap, "Map of test filename -> executable script content (.sh/.py/.js/.mjs)"), opt("allowTestRemovalReason", Str, "Explicit justification required if removing any previously confirmed test")])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Does NOT change active version. Omitted fields inherit from lastKnownGood. Write executable tests here before calling promote. Example: tool.call(name=\"tech_master.evolution_stage\", arguments={\"reason\":\"add ELF triage checklist\",\"rolePromptOverlay\":\"...\",\"tests\":{\"verify_overlay.sh\":\"#!/bin/sh\\ngrep -q ELF \\\"$HA_TM_EVO_ROLE_OVERLAY\\\"\"}})."),
    kr_mut("tech_master.evolution_transition", R::TECH_MASTER.or(R::SUB_TECH_MASTER), perm("tech_master", "tech_master_only_evolution_transition", SRC),
        "Promote a tested candidate (starts 30m verify window), confirm a live upgrade with evidence, or roll back.",
        &[req("action", StrEnum(&["promote", "confirm", "rollback"]), "Lifecycle transition"), opt("version", Str, "Candidate/active version ID (e.g. 'v0001')"), opt("targetVersion", Str, "Rollback target ('base' or confirmed version)"), opt("summary", Str, "Concise verification or rollback summary"), opt("evidence", Str, "Concrete live verification evidence (required for confirm)"), opt("reason", Str, "Rollback reason")])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("promote runs kernel-executed L0 checks + candidate tests, switches activeVersion into 'verifying' for 30 minutes, and spawns a live verification task. Unconfirmed upgrades auto-rollback at 30m with verify_timeout_30m."),
    kr_mut("tech_master.evolution_retrospective", R::TECH_MASTER.or(R::SUB_TECH_MASTER), perm("tech_master", "tech_master_only_evolution_retrospective", SRC),
        "Persist daily 02:00 CST retrospective summary under retrospectives/YYYY-MM-DD.md and log it in upgrade_history.jsonl.",
        &[req("summary", Str, "Daily retrospective summary"), opt("findings", Str, "Trace findings, regressions, or rollback root causes"), opt("actionsTaken", Str, "Rollbacks, stages, or follow-ups executed"), opt("date", Str, "Optional Beijing date YYYY-MM-DD (defaults to current CST date)")])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Example: tool.call(name=\"tech_master.evolution_retrospective\", arguments={\"summary\":\"Checked past 24h traces...\",\"findings\":\"No regression\"})."),
    kr_mut("tech_master.override_manage", R::TECH_MASTER.or(R::SUB_TECH_MASTER), perm("tech_master", "tech_master_only_override_manage", SRC),
        "Manage hot-loaded overrides for skills, prompts, and tools under ~/.humanagent/overrides/, watched evolution targets, dry-run shadow workers, and source graduation exports.",
        &[
            req("action", StrEnum(&["list", "inspect", "stage_candidate", "activate", "stage_and_activate", "dry_run", "rollback", "disable", "watch_add", "watch_remove", "watch_list", "export_graduation"]), "Override management action"),
            opt("kind", StrEnum(&["skill", "prompt", "tool"]), "Asset kind"),
            opt("id", Str, "Safe asset slug (e.g. 'web-search', 'explicit', 'remote.exec')"),
            opt("version", Str, "Optional staged or rollback version ID"),
            opt("mode", StrEnum(&["overlay", "replace"]), "Prompt override mode (default: overlay)"),
            opt("content", Str, "Main SKILL.md or prompt.md body"),
            opt("manifest", AnyObj, "Tool hot-override manifest JSON"),
            opt("scripts", StrMap, "Map of relative filename -> script content"),
            opt("tests", StrMap, "Map of test filename -> executable verification script content"),
            opt("reason", Str, "Why this change is applied or rolled back"),
            opt("directive", Str, "Shadow worker test task directive for action='dry_run'"),
            opt("workspaceCwd", Str, "Optional workspace cwd for action='dry_run'"),
            opt("minSamples", Int, "Minimum sample threshold for watched target audit"),
            opt("targetSuccessRatePct", Int, "Target success rate percent (0..100) for watched target audit"),
            opt("notes", Str, "Optional watch notes"),
            opt("allowBuiltinFallback", Bool, "Allow automatic fallback to Rust builtin if hot tool fails (default: true)"),
        ])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Load skill `hot-override-evolution` for KV-cache rules, hot-tool JSON protocol, and the full diagnose->research->stage_candidate->dry_run->activate->graduate workflow."),
    kr_ro("tech_master.override_telemetry", R::TECH_MASTER.or(R::SUB_TECH_MASTER), perm("tech_master", "tech_master_only_override_telemetry", SRC),
        "Inspect trajectory telemetry summaries, failure samples, watched-target audits, and dry-run shadow worker reports.",
        &[
            req("action", StrEnum(&["summary", "samples", "audit_watched", "dry_run_report"]), "Telemetry inspection action"),
            opt("kind", StrEnum(&["skill", "prompt", "tool"]), "Filter by asset kind"),
            opt("id", Str, "Filter by asset slug"),
            opt("taskId", Str, "Shadow worker taskId for action='dry_run_report'"),
            opt("sinceHours", Int, "Lookback window in hours (default: 24)"),
            opt("onlyFailures", Bool, "Filter action='samples' to failures only"),
            opt("limit", Int, "Max sample entries to return"),
        ])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Example: tool.call(name=\"tech_master.override_telemetry\", arguments={\"action\":\"audit_watched\",\"sinceHours\":24})."),

    // 9d. Dynamic Plugin RSI Host (Layer-2 Cold Only — Writes exclusively restricted to self-source TECH_MASTER) (5)
    kr_ro("plugin.inspect", R::TECH_MASTER.or(R::CEO), perm("tech_master_or_ceo", "plugin_rsi_read", SRC),
        "Inspect unified dynamic plugin registry state, live Sidecar health, rehearsal routes, and recent rehearsal receipts.",
        &[opt("pluginId", Str, "Optional plugin ID filter"), opt("limit", Int, "Max rehearsal receipts to return (default: 20)")])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Read-only view over ~/.humanagent/plugins/state.json, active rehearsal routes, and version-bound RehearsalReceipts."),
    kr_mut("plugin.stage", R::TECH_MASTER, perm("self_source_tech_master", "plugin_rsi_stage", SRC),
        "Validate and stage an immutable dynamic plugin version bundle under ~/.humanagent/plugins/<id>/versions/<ver>/.",
        &[req("manifest", AnyObj, "Canonical PluginManifest JSON object"), opt("bundleFiles", StrMap, "Optional map of relative path -> UTF-8 file content")])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Exclusively allowed for self-source TechMaster. Validates manifest against kind/transport/risk-tier floor before writing atomically. Does not change active version."),
    kr_mut("plugin.rehearse", R::TECH_MASTER, perm("self_source_tech_master", "plugin_rsi_rehearse", SRC),
        "Begin or complete an isolated rehearsal sub-agent project (rehearsal:<pluginId>:<version>) with kernel-verified WAL receipt gating.",
        &[
            req("action", StrEnum(&["begin", "complete"]), "Rehearsal phase"),
            req("pluginId", Str, "Registered plugin ID"),
            req("version", Str, "Staged candidate version"),
            opt("smokeDirective", Str, "Optional smoke directive override for action='begin'"),
            opt("spawnSubagent", Bool, "Spawn an isolated kernel rehearsal task for action='begin' (defaults true when smokeDirective is set)"),
            opt("e2eTaskId", Str, "Optional task ID matching the kernel-bound rehearsal task for action='complete'"),
            opt("summary", Str, "Concise rehearsal summary for action='complete'"),
        ])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Exclusively allowed for self-source TechMaster. action='begin' spawns candidate Sidecar (or validates WasmOperator), binds rehearsal:<id>:<ver>, and optionally spawns an isolated rehearsal task. action='complete' verifies task status/project from WAL and runtime call metrics directly (never trusts caller self-grading)."),
    kr_mut("plugin.promote", R::TECH_MASTER, perm("self_source_tech_master", "plugin_rsi_promote", SRC),
        "Evaluate risk-tiered promotion authority and hot-swap a rehearsed plugin version via graceful drain (High/Kernel tiers always require human UI approval).",
        &[
            req("pluginId", Str, "Registered plugin ID"),
            req("version", Str, "Candidate version with valid RehearsalReceipt"),
            opt("requestId", Str, "Optional human-approved UpgradeInbox requestId matching targetPlugin for Low-risk Gate 1 opt-in"),
        ])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Exclusively allowed for self-source TechMaster. Agent kernel calls never pass humanConfirmed=true; High/Kernel plugins return RequiresHumanApproval until confirmed from human UI."),
    kr_mut("plugin.rollback", R::TECH_MASTER, perm("self_source_tech_master", "plugin_rsi_rollback", SRC),
        "Roll back a dynamic plugin to its recorded LKG version, respawning LKG if needed and draining the failed version.",
        &[req("pluginId", Str, "Registered plugin ID"), opt("reason", Str, "Rollback reason")])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Exclusively allowed for self-source TechMaster. Restores lkg_version immediately without restarting humanagent-rs."),

    // 9e. Human-Gated Upgrade Inbox Intake & Read-Only Triage (Layer-2 Cold Only) (3)
    kr_mut("upgrade.request", R::ALL, perm("all_agents", "all_agents_dedup_intake", SRC),
        "Submit a structured, deduplicated upgrade request to ~/.humanagent/upgrade_inbox.json (never starts execution until human Gate 1 approval).",
        &[
            req("targetPlugin", Str, "Target plugin, module, or kernel component name"),
            req("summary", Str, "Concise problem or upgrade summary"),
            req("desiredCapability", Str, "Desired new or fixed capability"),
            req("evidenceRefs", StrArray, "At least one file:line, task ID, error log, or repro reference"),
            opt("category", StrEnum(&["low_risk_plugin", "high_risk_plugin", "kernel_ota"]), "Optional risk category hint"),
        ])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Deduplicates deterministically on normalized targetPlugin::signature (merges reporters and increments reportCount). Strictly intake-only."),
    kr_ro("upgrade.inbox_list", R::TECH_MASTER, perm("self_source_tech_master", "self_source_tech_master_only", SRC),
        "List upgrade requests from ~/.humanagent/upgrade_inbox.json (read-only).",
        &[
            opt("status", StrEnum(&["pendingApproval", "approved", "inProgress", "rehearsalPassed", "completed", "rejected"]), "Optional lifecycle status filter"),
            opt("limit", Int, "Max records to return (default: 50)"),
        ])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Read-only view over the human-gated upgrade inbox for self-source TechMaster."),
    kr_mut("upgrade.triage", R::TECH_MASTER, perm("self_source_tech_master", "self_source_tech_master_only", SRC),
        "Attach a read-only triageSummary and optional refined category to a pendingApproval upgrade request (zero code/worktree/plugin side effects).",
        &[
            req("requestId", Str, "Upgrade request ID in pendingApproval status"),
            req("triageSummary", Str, "Read-only impact & risk triage summary"),
            opt("category", StrEnum(&["low_risk_plugin", "high_risk_plugin", "kernel_ota"]), "Optional refined risk category"),
        ])
        .with_group(G::Evolution).with_hot(R::NONE)
        .with_l2("Allowed only while status == pendingApproval. Never creates worktrees, edits files, compiles, or stages plugins before human Gate 1 approval."),

    // 10. Reviewer Report & Unconditional Turn Yield (2)
    kr_mut("review.write_report", R::SUB_REVIEWER, perm("reviewer", "review_md_contract", SRC),
        "Write standalone 4-Dimensional Reviewer Markdown report and return reportPath.",
        &[opt("title", Str, "Optional report heading."), req("content", Str, "Full 4D Markdown report covering (1) 项目架构, (2) 合规, (3) 完成度, (4) 证据可完成性, plus explicit verdict on whether requirements are met and achievable.")])
        .with_group(G::Task).with_hot(R::NONE)
        .with_l2("Saves to ~/.humanagent/reviews/<ticket-or-task>.md for pre-delivery 4D verification. Pass returned reportPath into turn.end(verdict=..., reportPath=...)."),
    kr_exit("turn.end", EndTurnAlways, R::ALL, perm("all_agents", "turn_end_authority_conservation", "crates/ha-operators/src/fsm/object_coupling_table.rs:1"),
        "End turn.",
        &[req("outcome", StrEnum(&["succeeded", "failed", "stopped"]), ""), opt_for("verdict", StrEnum(&["ok", "rejected"]), "Reviewer verdict.", R::SUB_REVIEWER), opt_for("reportPath", Str, "Report path.", R::SUB_REVIEWER), opt("title", Str, ""), req("summary", Str, ""), opt("learned", Str, "Optional reusable lesson to save in checkpoint."), opt("note", Str, "Optional handoff or cleanup note to save in checkpoint."), opt("goalId", Str, "Optional goal tag (e.g. 'goal:A') on turn checkpoint."), opt("tags", StrArray, "Tags saved on turn checkpoint; kernel adds proj/task/goal/status tags."), opt("closeoutChecklist", Obj(CLOSEOUT_CHECKLIST_PARAMS), "Boolean closeout checklist ({goalsDone, verified, resourcesCleaned}) for succeeded closeout after write/exec tools."), opt("detail", Str, ""), opt("purpose", Str, ""), opt("process", Str, ""), opt("result", Str, ""), opt_for("userSummary", Str, "", R::USER_FACING), req_for("needsUserCorrection", Bool, "Required on every user-facing response: true (1) if the user expressed anger, dissatisfaction, correction, or praise (wakes Memory Agent); else false (0).", R::USER_FACING), opt("deliveryOutcome", StrEnum(DELIVERY_OUTCOMES), ""), opt("waitSinceBoardSeq", Int, ""), opt("wakeOn", StrEnum(&["mentions", "any"]), "")])
        .with_group(G::Core).expose(R::ALL)
        .with_l2("Commit a 3-layer checkpoint and yield once execution responsibility has a valid destination (in-flight delegation/command/timer wait, handed off, returned to creator, or explicit userSummary for staged standby). Optional learned/note persist in checkpoint; pass closeoutChecklist: {goalsDone, verified, resourcesCleaned} (booleans) on succeeded closeout after write/exec tools. Root Explicit/CEO/TechMaster sessions with NO in-flight async work are forbidden from calling turn.end without userSummary—call ask.user for human choices or task.close with userReply to close."),

    // 11. Native In-Process Workspace Batch Primitives (3 internal canonical targets of `fs.op`)
    ws_ro("fs.read_batch", R::ALL, perm("all_agents", "sandbox_read", SRC),
        "Read multiple workspace text files in one zero-subprocess batch.",
        &[req("paths", StrArray, ""), opt("startLine", Int, ""), opt("endLine", Int, ""), opt("purpose", Str, PURPOSE_DESC)])
        .with_group(G::Workspace),
    ws_mut("fs.multi_edit", R::WORKSPACE_WRITERS, perm("exec_agents", "sandbox_write_scope", SRC),
        "Apply exact text replacements atomically across one or more workspace files.",
        &[opt("path", Str, ""), req("edits", ObjArray(&[opt("path", Str, ""), req("oldText", Str, ""), req("newText", Str, "")]), ""), opt("purpose", Str, PURPOSE_DESC)])
        .with_group(G::Workspace),
    ws_mut("fs.regex_replace", R::WORKSPACE_WRITERS, perm("exec_agents", "sandbox_write_scope", SRC),
        "Run in-process Rust regex replacement across one or more workspace files without shell/python.",
        &[opt("path", Str, ""), opt("paths", StrArray, ""), req("pattern", Str, ""), req("replacement", Str, ""), opt("purpose", Str, PURPOSE_DESC)])
        .with_group(G::Workspace),

    // 12. Unified Action-Parameterized Family Operators (single-table L1 surface; `vdag.exec` & `edge.op` stay retired)
    ws_ro("fs.op", R::ALL, perm("all_agents", "sandbox_read", SRC),
        "File & batch op.",
        &[
            req("action", StrEnum(&["read", "read_batch", "read_image", "write", "edit", "multi_edit", "regex_replace"]), ""),
            opt("path", Str, ""),
            opt("paths", StrArray, ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Workspace).expose(R::ALL),
    ws_ro("code.op", R::ALL, perm("all_agents", "readonly_code_intel", SRC),
        "Code AST & search. Pattern defaults to literal matching; regex (|, .*, \\., ^) needs params.regex: true.",
        &[
            req("action", StrEnum(&["query", "search", "symbols", "calls", "value_flow", "files", "slice", "git", "struct", "batch", "diff_impact", "locate_read", "trace"]), "Native CLI subcommand; batch child cmd uses hyphenated native CLI names (value-flow, diff-impact)."),
            opt("query", Str, ""),
            opt("symbol", Str, ""),
            opt("scope", Str, ""),
            opt("file", Str, ""),
            opt("limit", Num, ""),
            opt("filesOnly", Bool, "search: list matching file paths only."),
            opt("count", Bool, "search: report match counts only."),
            opt("multiline", Bool, "search: allow patterns spanning lines."),
            opt("withTrace", Bool, "Append executionTrace and provenanceCommand to the compact answer."),
            opt("compact", Bool, "Compact output mode (default for code.op; not combinable with batch)."),
            opt("last", Bool, "trace: inspect the most recent run."),
            opt("runId", Str, "trace: inspect the run with this id."),
            opt("params", AnyObj, "search: {pattern, regex?: bool}; pattern defaults to literal matching. Regex (|, .*, \\., ^) needs regex: true. Nested params keys: files{glob,ext,depth,tree,stat,hidden,maxResults}; slice{ranges,maxTotalLines}; git{subcmd,rev,path,maxEntries}; struct{file,path,format}; diff_impact{rev,maxDepth}; locate_read{pattern|symbol,regex,word,contextLines,maxTotalLines}; batch.requests=[{id,cmd,args}] serialized to stdin JSON. Child cmd uses hyphenated native CLI names (value-flow, diff-impact); child args use CLI-style keys (range, max-total-lines, max-results). trace requires exactly one of last:true / runId; batch takes no outer compact."),
        ])
        .with_group(G::Code).expose(R::ALL),
    kr_mut("exec.op", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "sandbox_and_safety_guard", SRC),
        "Shell (>12s->jobId): run(command,timeoutSecs?)|remote_run(device,command)|status(jobId?)|cancel|machines.",
        &[
            req("action", StrEnum(&["run", "remote_run", "status", "cancel", "set_timeout", "machines"]), ""),
            opt("command", Str, ""),
            opt_for("device", Str, "Remote ZTerm node ID (not local path)", R::EDGE_EXEC.or(R::CEO)),
            opt("jobId", Str, ""),
            opt("timeoutSecs", Int, ""),
            opt("managed", Bool, ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Workspace).expose(R::ALL_NON_DESIGN.without(R::MEMORY)),
    kr_mut("swarm.op", R::ALL_NON_DESIGN, perm("all_agents", "explicit_coalesce_only", SRC),
        "Swarm, comms & board.",
        &[
            req("action", StrEnum(&["spawn", "send", "comm", "list", "read", "post", "board", "model", "rewire", "stop"]), ""),
            opt("taskId", Str, ""),
            opt("text", Str, ""),
            opt("mentions", StrArray, ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Swarm).expose(R::ALL_NON_DESIGN),
    kr_mut("task.op", R::ALL, perm("all_agents", "live_task_only", SRC),
        "Task & close.",
        &[
            req("action", StrEnum(&["set_title", "update_goal", "plan", "accept", "reject", "write_review", "close"]), ""),
            opt("taskId", Str, ""),
            opt("title", Str, ""),
            opt("mode", StrEnum(&["append", "replace"]), "For update_goal: append=add/supplement goal or portfolio item; replace=replace specific goalId item (when goalId set) or full overarching goal pivot (when goalId omitted, requires confirmFullGoalPivot=true)."),
            opt("goal", Str, "For update_goal: distilled goal/sub-constraint text. Minor steering fixes need NO update_goal."),
            opt("goalId", Str, "Goal tag (e.g. 'goal:A', 'goal:B'); keeps sibling goals intact."),
            opt("goalStatus", StrEnum(&["active", "waiting", "blocked", "done", "cancelled"]), "For update_goal: optional status of this goalId."),
            opt("linkedTaskIds", StrArray, "For update_goal: optional child taskIds or ticketIds linked to this goalId."),
            opt("tags", StrArray, "For close: terminal tags; kernel adds proj/task/status tags."),
            opt("confirmFullGoalPivot", Bool, "Set true for unscoped mode=\"replace\" after reviewing Goal->Steerings path."),
            opt("summary", Str, ""),
            opt("outcome", StrEnum(&["succeeded", "stopped", "failed"]), ""),
            opt("deliveryOutcome", Str, ""),
            opt_for("userReply", Str, "", R::USER_FACING),
            opt_for("needsUserCorrection", Bool, "On user-facing close: true (1) if user expressed anger, dissatisfaction, correction, or praise; else false (0).", R::USER_FACING),
            opt_for("content", Str, "", R::SUB_REVIEWER),
            opt("focus", Str, "Short plain-language live status phrase."),
            opt("steps", ObjArray(PLAN_STEP_PARAMS), "Ordered checklist of steps for action=\"plan\"."),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Task).expose(R::ALL),
    kr_mut("user.op", R::USER_FACING.or(R::AUDITOR), perm("explicit", "same_channel_reply", SRC),
        "User reply, present, ask & habits.",
        &[
            req("action", StrEnum(&["reply", "present", "ask", "habits_read", "habits_save"]), ""),
            opt("message", Str, ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Approval).expose(R::USER_FACING.or(R::AUDITOR)),
    kr_mut("escalate.op", R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "Escalation, approval & inbox.",
        &[
            req("action", StrEnum(&["ask_agent", "request_permission", "approve", "reject", "escalate", "inbox", "comm_inbox"]), ""),
            opt("taskId", Str, ""),
            opt_for("note", Str, "", R::USER_FACING.or(R::IMPLICIT)),
            opt_for("grantWriteScope", StrArray, "", R::USER_FACING.or(R::IMPLICIT)),
            opt_for("rememberForProject", Bool, "", R::USER_FACING.or(R::IMPLICIT)),
            opt("question", Str, ""),
            opt("options", StrArray, ""),
            opt("reason", Str, ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Approval).expose(R::ALL_NON_DESIGN.without(R::AUDITOR).without(R::SUB_AUDITOR)),
    kr_mut("checkpoint.op", R::ALL_NON_DESIGN, perm("all_agents", "scoped_read", SRC),
        "Save stage progress & compact live ctx w/ lookup history; trace/read inspect.",
        &[
            req("action", StrEnum(&["save", "rollback", "load", "read", "trace", "tree", "search", "edit", "prune"]), "save=save progress & compact; trace=journal"),
            opt("taskId", Str, ""),
            opt("checkpointId", Str, "Target ID"),
            opt("title", Str, "Tier 1 <=50 chars (w/ summary or conclusion=0-turn save)"),
            opt("summary", Str, "Tier 2 folded summary (150-500 chars)"),
            opt("conclusion", Str, "Stage progress/outcomes (alias/fallback for summary)"),
            opt("detail", Str, "Tier 3 full lossless original text & evidence"),
            opt("verifiedFacts", StrArray, "Verified file:line/cmd facts"),
            opt("artifacts", StrArray, ""),
            opt("nextGoal", Str, "Next stage goal"),
            opt("goalId", Str, "Goal tag (A or goal:A) for save/search"),
            opt("tags", StrArray, "Save/search tags; search default OR union"),
            opt("tagMatch", StrEnum(&["any", "all"]), "any=OR default; all=AND"),
            opt("onlyCompleted", Bool, "Completed tasks only (incl. cold)"),
            opt("sort", StrEnum(&["desc", "asc"]), "Timeline asc|desc"),
            opt("reason", Str, "Why saving progress (or rollback)"),
            opt("lessonLearned", Str, "Lesson"),
            opt("reclaimChildren", Bool, "Stop children"),
            opt("includeTrace", Bool, "Raw trace"),
            opt("keyword", Str, "Search"),
            opt("seq", Int, ""),
            opt("fromSeq", Int, ""),
            opt("toSeq", Int, ""),
            opt("kinds", StrArray, ""),
            opt("full", Bool, ""),
            opt("compact", Bool, "Compact live ctx"),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Checkpoint).expose(R::ALL_NON_DESIGN.without(R::MEMORY))
        .with_l2("Call action='save' proactively to save stage progress in-place—after sub-phases, large code/log reads, or before switching to edits/spawns (NOT handoff; pass title + conclusion + verifiedFacts + nextGoal for 0-extra-turn DirectSaveAndReset, or reason/goalId/tags alone for atomic JSON summary; compact defaults true): saves AgentSave checkpoint w/ file index & fingerprint, keeps ~10 paired steps, and continues your task (compact=false=archive-only). Inspect via action='read' (full=true) or action='trace' (taskId/checkpointId/keyword/seq/fromSeq/toSeq/kinds; pairedResultSeq returned; never scrape ~/.humanagent/tasks/). Branch via action='rollback' (alias 'load') w/ checkpointId, reason, lessonLearned. Search supports tags, goalId ('A'->'goal:A'), tagMatch any|all, onlyCompleted (incl. cold), sort asc|desc."),
    kr_mut("ledger.op", R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "Ledger ops.",
        &[
            req("action", StrEnum(&["bug_search", "bug_create", "bug_reopen", "bug_update", "ticket_create", "ticket_update", "ticket_resolve", "ticket_reject", "memory_commit", "memory_propose"]), ""),
            opt("bugId", Str, ""),
            opt("bugIds", StrArray, ""),
            opt("ticketId", Str, ""),
            opt("projectId", Str, ""),
            opt("goalId", Str, ""),
            opt("tags", StrArray, ""),
            opt("severity", Str, ""),
            opt("kind", Str, ""),
            opt("title", Str, ""),
            opt("summary", Str, ""),
            opt("query", Str, ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::BugTicket).expose(R::ORCH.or(R::MEMORY).or(R::VERIFIER)),
    kr_mut("schedule.op", R::ALL_NON_DESIGN.without(R::MEMORY), perm("all_agents", "bounded_timer", SRC),
        "Timer & patrol.",
        &[
            req("action", StrEnum(&["timer", "patrol_status", "patrol_subscribe", "patrol_unsubscribe", "patrol_create", "patrol_list", "patrol_update", "patrol_silence", "patrol_delete", "patrol_trigger"]), ""),
            opt("subAction", StrEnum(&["schedule", "list", "cancel"]), ""),
            opt("scheduleKind", StrEnum(&["once", "interval", "daily"]), ""),
            opt("delaySecs", Int, ""),
            opt("jobId", Str, ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Patrol).expose(R::ALL_NON_DESIGN.without(R::MEMORY)),
    kr_mut("gov.op", R::ALL_NON_DESIGN, perm("all_agents", "readonly_query", SRC),
        "Governance & charter.",
        &[
            req("action", StrEnum(&["charter_read", "charter_update", "policy_manage", "cluster_stabilize", "workspace_create", "qqbot_send"]), ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Admin).expose(R::ALL_NON_DESIGN),
    kr_mut("media.op", R::EDGE_EXEC.or(R::CEO), perm("explicit", "readonly_query", SRC),
        "Media, browser & files.",
        &[
            req("action", StrEnum(&["browser_nodes", "browser_op", "browser_takeover", "image_generate", "file_deliver", "file_hub", "file_sync", "node_upgrade", "vault_request_credential"]), ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Edge).expose(R::EDGE_EXEC.or(R::CEO)),
    kr_mut("mobile.op", R::EDGE_EXEC.or(R::CEO), perm("explicit", "mobile_device_pdp_guard", SRC),
        "Android & vscreen.",
        &[
            req("action", StrEnum(&["vscreen_create", "vscreen_destroy", "vscreen_launch_app", "vscreen_observe", "vscreen_act", "vscreen_status", "android_list_apps", "android_a11y", "android_browser_search", "android_export_visible"]), ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Edge).expose(R::EDGE_EXEC.or(R::CEO)),
    kr_mut("desktop.op", R::CUA_EXECUTORS, perm("cua_executors", "cua_host_app_guard", SRC),
        "macOS desktop CUA.",
        &[
            req("action", StrEnum(&["cua_op", "cua_batch", "cua_reset"]), ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Edge).expose(R::CUA_EXECUTORS),
    kr_mut("mcp.op", R::MCP_EXECUTORS.or(R::MGR), perm("mcp_event_readers", "mcp_event_read_guard", SRC),
        "MCP tools & events.",
        &[
            req("action", StrEnum(&["call", "list_servers", "list_tools", "list_resources", "read_resource", "list_events", "events_list_subscriptions", "events_manage"]), ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Mcp).expose(R::MCP_EXECUTORS.or(R::MGR)),
    kr_mut("evo.op", R::ALL, perm("all_agents", "all_agents_dedup_intake", SRC),
        "Evolution & plugins.",
        &[
            req("action", StrEnum(&["evolution_inspect", "evolution_stage", "evolution_transition", "evolution_retrospective", "override_manage", "override_telemetry", "plugin_inspect", "plugin_stage", "plugin_rehearse", "plugin_promote", "plugin_rollback", "upgrade_request", "upgrade_inbox_list", "upgrade_triage"]), ""),
            opt("params", AnyObj, ""),
        ])
        .with_group(G::Evolution).expose(R::ALL),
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
            opt("rememberForProject", Bool, ""),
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
        "agent.session_create",
        "human_ui_only",
        &[opt("title", Str, ""), opt("kind", Str, "")],
    ),
    http_op(
        "agent.session_select",
        "human_ui_only",
        &[req("sessionId", Str, "")],
    ),
    http_op(
        "agent.session_revive",
        "human_ui_only",
        &[req("sessionId", Str, ""), opt("confirmTransferIngress", Bool, "")],
    ),
    http_op(
        "agent.session_rename",
        "human_ui_only",
        &[req("sessionId", Str, ""), req("title", Str, "")],
    ),
    http_op(
        "agent.session_archive",
        "human_ui_only",
        &[req("sessionId", Str, "")],
    ),
    http_op(
        "agent.session_restore",
        "human_ui_only",
        &[req("sessionId", Str, "")],
    ),
    http_op(
        "agent.session_delete",
        "human_ui_only",
        &[req("sessionId", Str, "")],
    ),
    http_op(
        "agent.session_remove",
        "human_ui_only",
        &[opt("seq", Int, ""), opt("sessionId", Str, "")],
    ),
    http_op(
        "agent.session_fork",
        "human_ui_only",
        &[opt("seq", Int, ""), opt("sessionId", Str, "")],
    ),
    http_op(
        "agent.session_rerun",
        "human_ui_only",
        &[
            opt("seq", Int, ""),
            opt("sessionId", Str, ""),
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
            opt("storageSecret", Str, ""),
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
    http_op(
        "daemon.rollback",
        "human_ui_only",
        &[
            opt("targetReleaseId", Str, ""),
            opt("reason", Str, ""),
            opt("restart", Bool, ""),
        ],
    ),
    http_op(
        "daemon.reverse_rollback",
        "human_ui_only",
        &[opt("restart", Bool, "")],
    ),
    http_op(
        "daemon.lkg_promote",
        "human_ui_only",
        &[opt("reason", Str, "")],
    ),
    http_op("cluster.promote", "human_ui_only", &[]),
    http_op(
        "cluster.designate_ceo",
        "human_ui_only",
        &[opt("targetNodeId", Str, "")],
    ),
    http_op(
        "node.update_override",
        "human_ui_only",
        &[
            opt("nodeId", Str, ""),
            opt("nodeType", Str, ""),
            opt("platform", Str, ""),
            opt("displayName", Str, ""),
            opt("note", Str, ""),
            opt("pinnedServices", StrArray, ""),
            opt("storageSpec", AnyObj, ""),
            opt("storagePriority", Int, ""),
            opt("archived", Bool, ""),
        ],
    ),
    http_op(
        "node.register_manual",
        "human_ui_only",
        &[
            opt("nodeId", Str, ""),
            opt("displayName", Str, ""),
            opt("nodeType", Str, ""),
            opt("platform", Str, ""),
            opt("probeHost", Str, ""),
            opt("probePort", Int, ""),
            opt("services", StrArray, ""),
            opt("storageSpec", AnyObj, ""),
            opt("note", Str, ""),
        ],
    ),
    http_op(
        "node.archive",
        "human_ui_only",
        &[opt("nodeId", Str, ""), opt("archived", Bool, "")],
    ),
    http_op(
        "storage.set_default",
        "human_ui_only",
        &[
            opt("scope", Str, ""),
            opt("projectId", Str, ""),
            opt("nodeId", Str, ""),
        ],
    ),
    http_op(
        "storage.probe_node",
        "human_ui_only",
        &[opt("nodeId", Str, "")],
    ),
    http_op(
        "connection_route.update_policy",
        "human_ui_only",
        &[
            opt("defaultMode", StrEnum(&["auto", "manual"]), ""),
            opt("defaultPriority", StrArray, ""),
            opt("manualTransport", Str, ""),
            opt("allowManualFallback", Bool, ""),
            opt("udpPunchEnabled", Bool, ""),
            opt("stunServers", StrArray, ""),
            opt("directConnectTimeoutMs", Int, ""),
            opt("probeIntervalSecs", Int, ""),
            opt("nodeId", Str, ""),
            opt("nodeOverride", AnyObj, ""),
            opt("clearNodeOverride", Bool, ""),
        ],
    ),
    http_op(
        "connection_route.probe",
        "human_ui_only",
        &[
            opt("nodeId", Str, ""),
            opt("includeUdpPunch", Bool, ""),
        ],
    ),
    http_op(
        "hot_override.manage",
        "human_ui_only",
        &[
            req("action", StrEnum(&["list", "inspect", "stage_candidate", "activate", "stage_and_activate", "dry_run", "rollback", "disable", "watch_add", "watch_remove", "watch_list", "export_graduation"]), ""),
            opt("kind", StrEnum(&["skill", "prompt", "tool"]), ""),
            opt("id", Str, ""),
            opt("version", Str, ""),
            opt("mode", StrEnum(&["overlay", "replace"]), ""),
            opt("content", Str, ""),
            opt("manifest", AnyObj, ""),
            opt("scripts", StrMap, ""),
            opt("tests", StrMap, ""),
            opt("reason", Str, ""),
            opt("directive", Str, ""),
            opt("workspaceCwd", Str, ""),
            opt("minSamples", Int, ""),
            opt("targetSuccessRatePct", Int, ""),
            opt("notes", Str, ""),
            opt("allowBuiltinFallback", Bool, ""),
        ],
    ),
    http_op(
        "plugin.stage",
        "human_ui_only",
        &[
            req("manifest", AnyObj, ""),
            opt("bundleFiles", StrMap, ""),
        ],
    ),
    http_op(
        "plugin.rehearse",
        "human_ui_only",
        &[
            req("action", StrEnum(&["begin", "complete"]), ""),
            req("pluginId", Str, ""),
            req("version", Str, ""),
            opt("smokeDirective", Str, ""),
            opt("e2eTaskId", Str, ""),
            opt("e2eTaskPassed", Bool, ""),
            opt("errorCount", Int, ""),
            opt("latencyP95Ms", Int, ""),
            opt("summary", Str, ""),
        ],
    ),
    http_op(
        "plugin.promote",
        "human_ui_only",
        &[
            req("pluginId", Str, ""),
            req("version", Str, ""),
            opt("humanConfirmed", Bool, ""),
        ],
    ),
    http_op(
        "plugin.rollback",
        "human_ui_only",
        &[
            req("pluginId", Str, ""),
            opt("reason", Str, ""),
        ],
    ),
    http_op(
        "plugin.set_auto_evolve",
        "human_ui_only",
        &[req("enabled", Bool, "")],
    ),
    http_op(
        "upgrade.approve",
        "human_ui_only",
        &[
            req("requestId", Str, ""),
            opt("autoPromoteLowRisk", Bool, ""),
        ],
    ),
    http_op(
        "upgrade.reject",
        "human_ui_only",
        &[
            req("requestId", Str, ""),
            opt("reason", Str, ""),
        ],
    ),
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
    http_op("runtime.set_self_source_repo", "human_ui_only", &[opt("selfSourceRepoPath", Str, "")]),
    http_op("runtime.set_bedrock_tunables", "human_ui_only", &[opt("tunables", AnyObj, "")]),
    http_op("runtime.reload_settings", "human_ui_only", &[]),
    http_op(
        "runtime.save_ui_state",
        "human_ui_only",
        &[
            opt("state", AnyObj, ""),
            opt("activeProjectId", Str, ""),
            opt("activeAgentKey", Str, ""),
            opt("activeSessionId", Str, ""),
            opt("activeSessionByAgent", AnyObj, ""),
            opt("activeCenterTab", Str, ""),
            opt("techMasterModeAgents", StrArray, ""),
            opt("expandedHistoryProjects", StrArray, ""),
            opt("expandedFolds", StrArray, ""),
            opt("collapsedFolds", StrArray, ""),
            opt("leftSidebarCollapsed", Bool, ""),
        ],
    ),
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
    http_op(
        "zterm.exec",
        "human_ui_only",
        &[
            req("device", Str, ""),
            req("command", Str, ""),
            opt("session", Str, ""),
            opt("cwd", Str, ""),
            opt("ttl", Str, ""),
            opt("timeoutSec", Int, ""),
            opt("useSudo", Bool, ""),
        ],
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
            opt("berserkMode", Bool, ""),
            opt("autoAuditEnabled", Bool, ""),
            opt("autoAuditBugThreshold", Int, ""),
            opt("autoDispatchBugsEnabled", Bool, ""),
            opt("autoDispatchIdleThreshold", Int, ""),
            opt("autoDispatchCooldownSecs", Int, ""),
        ],
    ),
    http_op("project.delete", "human_ui_only", &[opt("force", Bool, "")]),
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

struct CodeArgumentRejection {
    action: &'static str,
    flag: &'static str,
    forbidden: &'static [char],
    message: &'static str,
}

const CODE_ARGUMENT_REJECTIONS: &[CodeArgumentRejection] = &[CodeArgumentRejection {
    action: "symbols",
    flag: "--symbol",
    forbidden: &['*', '?'],
    message: "symbols requires an exact symbol without * or ?. Use list: true in params for top-level symbols or action: \"files\" for path/glob listing where available.",
}];

/// Decide on the lowered code.op arguments before resolving the backend.
pub fn code_argument_rejection(action: &str, args: &[String]) -> Option<&'static str> {
    appsdk_table_engine::find_rule(CODE_ARGUMENT_REJECTIONS, |row| {
        row.action == action && args.windows(2).any(|pair| {
            pair[0] == row.flag && pair[1].contains(row.forbidden)
        })
    })
    .expect("code argument rejection rules must be unambiguous")
    .map(|row| row.message)
}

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

#[cfg(test)]
mod routecodex_selection_tests {
    use super::*;

    #[test]
    fn bug0213_code_search_contract_documents_literal_default_and_regex_opt_in() {
        let row = lookup_op_contract("code.op").unwrap();
        let params = row.params.iter().find(|p| p.name == "params").unwrap();
        for description in [row.description, params.desc] {
            assert!(description.contains("literal matching"));
            assert!(description.contains("regex: true"));
            for syntax in ["|", ".*", "\\.", "^"] {
                assert!(description.contains(syntax), "missing {syntax}: {description}");
            }
        }
    }

    #[test]
    fn p4a_code_contract_preserves_existing_actions_and_adds_canonical_actions() {
        let row = lookup_op_contract("code.op").unwrap();
        let action = row.params.iter().find(|p| p.name == "action").unwrap();
        let ParamType::StrEnum(actions) = action.ty else {
            panic!("code.op action must be a StrEnum");
        };
        for legacy in ["query", "search", "symbols", "calls", "value_flow"] {
            assert!(actions.contains(&legacy), "missing legacy action {legacy}");
        }
        for added in [
            "files",
            "slice",
            "git",
            "struct",
            "batch",
            "diff_impact",
            "locate_read",
            "trace",
        ] {
            assert!(actions.contains(&added), "missing canonical action {added}");
        }
        assert_eq!(actions.len(), 13, "code.op must declare exactly 13 actions");
        let mut sorted = actions.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), actions.len(), "duplicate code.op actions");
    }

    #[test]
    fn p4a_code_contract_documents_trace_search_and_native_batch_shape() {
        let row = lookup_op_contract("code.op").unwrap();
        for name in ["withTrace", "compact", "last", "runId", "filesOnly", "count", "multiline"] {
            let param = row
                .params
                .iter()
                .find(|p| p.name == name)
                .unwrap_or_else(|| panic!("missing code.op param {name}"));
            assert!(matches!(param.ty, ParamType::Bool | ParamType::Int | ParamType::Str));
        }
        let params = row.params.iter().find(|p| p.name == "params").unwrap();
        let desc = params.desc;
        assert!(desc.contains("literal matching"));
        assert!(desc.contains("regex: true"));
        for fragment in ["requests", "id", "cmd", "args", "stdin JSON"] {
            assert!(desc.contains(fragment), "missing batch shape fragment {fragment}: {desc}");
        }
        assert!(desc.contains("last:true / runId"), "missing trace exclusivity: {desc}");
        for nested in [
            "files{glob,ext,depth,tree,stat,hidden,maxResults}",
            "slice{ranges,maxTotalLines}",
            "git{subcmd,rev,path,maxEntries}",
            "struct{file,path,format}",
            "diff_impact{rev,maxDepth}",
            "locate_read{pattern|symbol,regex,word,contextLines,maxTotalLines}",
        ] {
            assert!(desc.contains(nested), "missing nested params {nested}: {desc}");
        }
        assert!(desc.contains("value-flow, diff-impact"));
        assert!(desc.contains("range, max-total-lines, max-results"));
    }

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
