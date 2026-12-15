//! Executable Runtime DAG Tables, Typed Subject Chip Registry & Permission Policy Overlay.
//!
//! Capabilities in this module:
//! 1. Executable L0/L3 SESE DAG wiring tables (`WORKSPACE_CREATE_DAG`,
//!    `WATCHDOG_ANOMALY_SWEEP_DAG`, `MEMORY_APPROVAL_SETTLEMENT_DAG`, `QQBOT_INBOUND_DISPATCH_DAG`).
//! 2. Export of both remaining L0/L3 DAG tables AND all L0/L1/L2 `CompositeChip` pipelines
//!    (`subjectChips`, `S1..S6`) via `export_runtime_dag_tables_json()`.
//! 3. `RuntimePolicyTableOverride`: structured, fail-closed runtime overlay on top of
//!    `ROLE_SCOPE_AND_TOOL_TABLE` and `APPROVAL_AUTHORITY_TABLE`.

use super::approval_policy_op::{
    export_approval_authority_matrix_json, is_role_workspace_sandbox_unrestricted,
    lookup_approval_policy, lookup_role_scope_and_tool, resolve_role_profile_id,
    should_extend_sandbox_with_write_scope, ApprovalRouteTarget, ApprovalTrigger, RoleProfileId,
    ToolConfigAuthority,
};
use super::dag_engine::{export_dag_json, DagEdge, DagNodeMeta, DagTable};
use crate::chip::{ChipStepMeta, CompositeChip};
use crate::subjects::{
    s1_governance::S1_POLICY_GOVERNANCE,
    s2_archive::{S2_BUG_CREATE, S2_BUG_DISPATCH, S2_BUG_TRANSITION},
    s3_commitment::{S3_TICKET_CREATE_ADMISSION, S3_TICKET_DISPATCH, S3_TICKET_SETTLEMENT},
    s4_execution::{S4_TASK_CREATE_ADMISSION, S4_TASK_MUTATION, S4_TASK_WAKEUP},
    s5_turn_verification::{S5_REVIEW_ACCEPTANCE, S5_STREAM_STEP_ROUTE, S5_TOOL_EXEC_GATE},
    s6_escalation_intake::{S6_ESCALATION_TRIAGE, S6_INBOX_INTAKE},
};
use ha_types::{ConsoleAgentRole, SubagentRole};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

// Tool Execution, Task Create/Dispatch/Wakeup/Mutate, Review Acceptance, Escalation Triage,
// Live Stream Step, Ticket, and Bug lifecycles are executed via typed `CompositeChip` pipelines
// in `ha_operators::subjects::{s2_archive, s3_commitment, s4_execution, s5_turn_verification, s6_escalation_intake}`.

// Ticket & Bug lifecycle execution moved to S2 Archive & S3 Commitment typed chips
// (`ha_operators::subjects::{s2_archive, s3_commitment}` and `ha_runtime::subjects`).


// ---------------------------------------------------------------------------
// 2g. Executable DAG Table: Workspace / Project Create (`WORKSPACE_CREATE_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceCreateNode {
    AuthorizeWorkspaceRole,
    ValidateWorkspacePath,
    DedupeOrRegisterWorkspace,
    FinalizeWorkspaceCreate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceCreateBranch {
    Next,
    ReusedExisting,
    CreatedNew,
    Rejected,
}

/// @table:dag object=WorkspaceCreateGate module=workspace_registry
pub const WORKSPACE_CREATE_DAG: DagTable<WorkspaceCreateNode, WorkspaceCreateBranch> = DagTable {
    id: "workspace_create_gate",
    title: "工作区与项目创建准入、路径隔离与幂等注册可执行 SESE DAG",
    entry: WorkspaceCreateNode::AuthorizeWorkspaceRole,
    exit: WorkspaceCreateNode::FinalizeWorkspaceCreate,
    nodes: &[
        DagNodeMeta::new(
            WorkspaceCreateNode::AuthorizeWorkspaceRole,
            "authorize_workspace_role",
            "按 ROLE_SCOPE_AND_TOOL_TABLE 校验全局工作区管理权限（CEO）",
        ),
        DagNodeMeta::new(
            WorkspaceCreateNode::ValidateWorkspacePath,
            "validate_workspace_path",
            "拦截内部运行态 data_root 目录误注册并校验/按需创建本地目录",
        ),
        DagNodeMeta::new(
            WorkspaceCreateNode::DedupeOrRegisterWorkspace,
            "dedupe_or_register_workspace",
            "按 (cwd, machineId) 幂等复用既有工作区或创建新工作区与项目节点",
        ),
        DagNodeMeta::new(
            WorkspaceCreateNode::FinalizeWorkspaceCreate,
            "finalize_workspace_create",
            "统一收敛返回工作区注册结果、远端同步计划或结构化拒绝（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            WorkspaceCreateNode::AuthorizeWorkspaceRole,
            WorkspaceCreateBranch::Next,
            WorkspaceCreateNode::ValidateWorkspacePath,
            "具备全局工作区创建权限",
        ),
        DagEdge::new(
            WorkspaceCreateNode::AuthorizeWorkspaceRole,
            WorkspaceCreateBranch::Rejected,
            WorkspaceCreateNode::FinalizeWorkspaceCreate,
            "非 CEO 越权调用拒绝汇聚",
        ),
        DagEdge::new(
            WorkspaceCreateNode::ValidateWorkspacePath,
            WorkspaceCreateBranch::Next,
            WorkspaceCreateNode::DedupeOrRegisterWorkspace,
            "目录边界合法",
        ),
        DagEdge::new(
            WorkspaceCreateNode::ValidateWorkspacePath,
            WorkspaceCreateBranch::Rejected,
            WorkspaceCreateNode::FinalizeWorkspaceCreate,
            "内部目录污染或路径不存在拒绝汇聚",
        ),
        DagEdge::new(
            WorkspaceCreateNode::DedupeOrRegisterWorkspace,
            WorkspaceCreateBranch::ReusedExisting,
            WorkspaceCreateNode::FinalizeWorkspaceCreate,
            "命中既有工作区幂等复用",
        ),
        DagEdge::new(
            WorkspaceCreateNode::DedupeOrRegisterWorkspace,
            WorkspaceCreateBranch::CreatedNew,
            WorkspaceCreateNode::FinalizeWorkspaceCreate,
            "新工作区与项目创建完成",
        ),
    ],
};

// ---------------------------------------------------------------------------
// 2h. Executable DAG Table: Watchdog 5-Phase Anomaly Sweep (`WATCHDOG_ANOMALY_SWEEP_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogAnomalySweepNode {
    ReconcileGlobalLedgers,
    SweepMissingLivePoolOrphans,
    AlertAbnormalChildrenImmediate,
    WakeSettledChildWaves,
    WakeReadyForReviewOwners,
    SweepUnattendedTicketHolders,
    PersistAndFinalizeSweep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogAnomalySweepBranch {
    Next,
}

/// @table:dag object=WatchdogAnomalySweep module=watchdog
pub const WATCHDOG_ANOMALY_SWEEP_DAG: DagTable<
    WatchdogAnomalySweepNode,
    WatchdogAnomalySweepBranch,
> = DagTable {
    id: "watchdog_anomaly_sweep",
    title: "守护巡检 5 阶段状态异常、子任务波次收口与持票唤醒可执行 SESE DAG",
    entry: WatchdogAnomalySweepNode::ReconcileGlobalLedgers,
    exit: WatchdogAnomalySweepNode::PersistAndFinalizeSweep,
    nodes: &[
        DagNodeMeta::new(
            WatchdogAnomalySweepNode::ReconcileGlobalLedgers,
            "reconcile_global_ledgers",
            "对齐全局 Ticket 与 Bug 台账守恒状态",
        ),
        DagNodeMeta::new(
            WatchdogAnomalySweepNode::SweepMissingLivePoolOrphans,
            "sweep_missing_live_pool_orphans",
            "Phase 1：经 ORPHAN_LIVE_POOL_ANOMALY_TABLE 检测脱离活跃池的运行/排队任务",
        ),
        DagNodeMeta::new(
            WatchdogAnomalySweepNode::AlertAbnormalChildrenImmediate,
            "alert_abnormal_children_immediate",
            "Phase 1.5：经 ABNORMAL_CHILD_ALERT_TABLE 即时上报单个失败/停止子任务",
        ),
        DagNodeMeta::new(
            WatchdogAnomalySweepNode::WakeSettledChildWaves,
            "wake_settled_child_waves",
            "Phase 2：经 CHILD_WAVE_SETTLEMENT_TABLE 唤醒子任务波次已全部收口的父任务",
        ),
        DagNodeMeta::new(
            WatchdogAnomalySweepNode::WakeReadyForReviewOwners,
            "wake_ready_for_review_owners",
            "Phase 3：经 REVIEW_WAKEUP_CANDIDATE_TABLE 唤醒待验收发起人或兜底显式入口",
        ),
        DagNodeMeta::new(
            WatchdogAnomalySweepNode::SweepUnattendedTicketHolders,
            "sweep_unattended_ticket_holders",
            "Phase 4：经 TicketHolderWatchdog 合并唤醒闲置持票人或上报 Provider 熔断",
        ),
        DagNodeMeta::new(
            WatchdogAnomalySweepNode::PersistAndFinalizeSweep,
            "persist_and_finalize_sweep",
            "按需持久化去重游标并统一输出巡检结果（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            WatchdogAnomalySweepNode::ReconcileGlobalLedgers,
            WatchdogAnomalySweepBranch::Next,
            WatchdogAnomalySweepNode::SweepMissingLivePoolOrphans,
            "台账对齐完成",
        ),
        DagEdge::new(
            WatchdogAnomalySweepNode::SweepMissingLivePoolOrphans,
            WatchdogAnomalySweepBranch::Next,
            WatchdogAnomalySweepNode::AlertAbnormalChildrenImmediate,
            "Phase 1 完成",
        ),
        DagEdge::new(
            WatchdogAnomalySweepNode::AlertAbnormalChildrenImmediate,
            WatchdogAnomalySweepBranch::Next,
            WatchdogAnomalySweepNode::WakeSettledChildWaves,
            "Phase 1.5 完成",
        ),
        DagEdge::new(
            WatchdogAnomalySweepNode::WakeSettledChildWaves,
            WatchdogAnomalySweepBranch::Next,
            WatchdogAnomalySweepNode::WakeReadyForReviewOwners,
            "Phase 2 完成",
        ),
        DagEdge::new(
            WatchdogAnomalySweepNode::WakeReadyForReviewOwners,
            WatchdogAnomalySweepBranch::Next,
            WatchdogAnomalySweepNode::SweepUnattendedTicketHolders,
            "Phase 3 完成",
        ),
        DagEdge::new(
            WatchdogAnomalySweepNode::SweepUnattendedTicketHolders,
            WatchdogAnomalySweepBranch::Next,
            WatchdogAnomalySweepNode::PersistAndFinalizeSweep,
            "Phase 4 完成收敛",
        ),
    ],
};

// Review Acceptance, Escalation Triage, and Live Stream Step DAGs moved to S5/S6 typed chips.

// ---------------------------------------------------------------------------
// 2l. Executable DAG Table: Memory Approval & Doc Settlement (`MEMORY_APPROVAL_SETTLEMENT_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryApprovalSettlementNode {
    ValidateApprovalTransition,
    AppendPendingLedgerEvent,
    SyncErpSkillLedgerAndDocs,
    SyncStandardMemoryDoc,
    FinalizeMemorySettlement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryApprovalSettlementBranch {
    Denied,
    ValidTransition,
    NoMatchingEntry,
    ErpSkillScope,
    StandardDocScope,
    Next,
}

/// @table:dag object=MemoryApprovalSettlement module=memory_approval
pub const MEMORY_APPROVAL_SETTLEMENT_DAG: DagTable<
    MemoryApprovalSettlementNode,
    MemoryApprovalSettlementBranch,
> = DagTable {
    id: "memory_approval_settlement",
    title: "记忆提案人类审批、ERP Skill 文档同步与两层落盘可执行 SESE DAG",
    entry: MemoryApprovalSettlementNode::ValidateApprovalTransition,
    exit: MemoryApprovalSettlementNode::FinalizeMemorySettlement,
    nodes: &[
        DagNodeMeta::new(
            MemoryApprovalSettlementNode::ValidateApprovalTransition,
            "validate_approval_transition",
            "加载活跃记忆条目并经 MemoryApprovalFSM 校验人类批准/拒绝合法性",
        ),
        DagNodeMeta::new(
            MemoryApprovalSettlementNode::AppendPendingLedgerEvent,
            "append_pending_ledger_event",
            "追加 memory.approved / memory.removed 事件并按元复盘表打标 trackReflection",
        ),
        DagNodeMeta::new(
            MemoryApprovalSettlementNode::SyncErpSkillLedgerAndDocs,
            "sync_erp_skill_ledger_and_docs",
            "原子更新或剥离 erp-improvements.md 与目标 SKILL.md 演进区块",
        ),
        DagNodeMeta::new(
            MemoryApprovalSettlementNode::SyncStandardMemoryDoc,
            "sync_standard_memory_doc",
            "原子更新或剥离全局/偏好/项目 Markdown 记忆文件标记区块",
        ),
        DagNodeMeta::new(
            MemoryApprovalSettlementNode::FinalizeMemorySettlement,
            "finalize_memory_settlement",
            "统一收敛返回记忆结算落盘结果（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            MemoryApprovalSettlementNode::ValidateApprovalTransition,
            MemoryApprovalSettlementBranch::Denied,
            MemoryApprovalSettlementNode::FinalizeMemorySettlement,
            "状态机拒绝非法审批转移收敛",
        ),
        DagEdge::new(
            MemoryApprovalSettlementNode::ValidateApprovalTransition,
            MemoryApprovalSettlementBranch::ValidTransition,
            MemoryApprovalSettlementNode::AppendPendingLedgerEvent,
            "审批转移校验通过",
        ),
        DagEdge::new(
            MemoryApprovalSettlementNode::AppendPendingLedgerEvent,
            MemoryApprovalSettlementBranch::NoMatchingEntry,
            MemoryApprovalSettlementNode::FinalizeMemorySettlement,
            "无活跃文档条目需同步直接收敛",
        ),
        DagEdge::new(
            MemoryApprovalSettlementNode::AppendPendingLedgerEvent,
            MemoryApprovalSettlementBranch::ErpSkillScope,
            MemoryApprovalSettlementNode::SyncErpSkillLedgerAndDocs,
            "命中 erp_skill 作用域同步 Skill 文档",
        ),
        DagEdge::new(
            MemoryApprovalSettlementNode::AppendPendingLedgerEvent,
            MemoryApprovalSettlementBranch::StandardDocScope,
            MemoryApprovalSettlementNode::SyncStandardMemoryDoc,
            "命中常规记忆作用域同步目标 Markdown",
        ),
        DagEdge::new(
            MemoryApprovalSettlementNode::SyncErpSkillLedgerAndDocs,
            MemoryApprovalSettlementBranch::Next,
            MemoryApprovalSettlementNode::FinalizeMemorySettlement,
            "ERP 台账与 Skill 文档同步完成收敛",
        ),
        DagEdge::new(
            MemoryApprovalSettlementNode::SyncStandardMemoryDoc,
            MemoryApprovalSettlementBranch::Next,
            MemoryApprovalSettlementNode::FinalizeMemorySettlement,
            "常规记忆文档同步完成收敛",
        ),
    ],
};

// ---------------------------------------------------------------------------
// 2m. Executable DAG Table: QQBot Inbound Dispatch (`QQBOT_INBOUND_DISPATCH_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqbotInboundDispatchNode {
    ResolveInboundTarget,
    ReplyNotFoundAndAbort,
    RelayRemoteHttpOrZterm,
    AssembleLocalPromptAndMedia,
    DeliverLocalChatAndBroadcast,
    FinalizeQqInbound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqbotInboundDispatchBranch {
    TargetNotFound,
    RemoteTarget,
    LocalTarget,
    Next,
}

/// @table:dag object=QqbotInboundDispatch module=qqbot
pub const QQBOT_INBOUND_DISPATCH_DAG: DagTable<
    QqbotInboundDispatchNode,
    QqbotInboundDispatchBranch,
> = DagTable {
    id: "qqbot_inbound_dispatch",
    title: "QQBot 来信前缀/引用路由、跨机 HTTP/ZTerm 转发与本地多模态投递可执行 SESE DAG",
    entry: QqbotInboundDispatchNode::ResolveInboundTarget,
    exit: QqbotInboundDispatchNode::FinalizeQqInbound,
    nodes: &[
        DagNodeMeta::new(
            QqbotInboundDispatchNode::ResolveInboundTarget,
            "resolve_inbound_target",
            "经 QQ_TARGET_ROUTE_DECISION_TABLE 解析 [project] / [machine.project] / 引用头",
        ),
        DagNodeMeta::new(
            QqbotInboundDispatchNode::ReplyNotFoundAndAbort,
            "reply_not_found_and_abort",
            "显式目标不存在时原路提示 /list 并安全阻断错投",
        ),
        DagNodeMeta::new(
            QqbotInboundDispatchNode::RelayRemoteHttpOrZterm,
            "relay_remote_http_or_zterm",
            "优先直连远端节点 HTTP /api/qqbot/inbound，失败回退 ZTerm 持久化队列",
        ),
        DagNodeMeta::new(
            QqbotInboundDispatchNode::AssembleLocalPromptAndMedia,
            "assemble_local_prompt_and_media",
            "装配哪里入哪里出协议头、引用摘要与 <=4MB 图片 Base64 多模态附件",
        ),
        DagNodeMeta::new(
            QqbotInboundDispatchNode::DeliverLocalChatAndBroadcast,
            "deliver_local_chat_and_broadcast",
            "投递本地 CEO / 项目显式 Agent 会话并广播 qqbot.inbound 事件",
        ),
        DagNodeMeta::new(
            QqbotInboundDispatchNode::FinalizeQqInbound,
            "finalize_qq_inbound",
            "统一输出跨机/本地来信路由回执（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            QqbotInboundDispatchNode::ResolveInboundTarget,
            QqbotInboundDispatchBranch::TargetNotFound,
            QqbotInboundDispatchNode::ReplyNotFoundAndAbort,
            "显式地址未命中已注册项目",
        ),
        DagEdge::new(
            QqbotInboundDispatchNode::ResolveInboundTarget,
            QqbotInboundDispatchBranch::RemoteTarget,
            QqbotInboundDispatchNode::RelayRemoteHttpOrZterm,
            "命中远端机器项目",
        ),
        DagEdge::new(
            QqbotInboundDispatchNode::ResolveInboundTarget,
            QqbotInboundDispatchBranch::LocalTarget,
            QqbotInboundDispatchNode::AssembleLocalPromptAndMedia,
            "命中本机 CEO 或项目显式 Agent",
        ),
        DagEdge::new(
            QqbotInboundDispatchNode::ReplyNotFoundAndAbort,
            QqbotInboundDispatchBranch::Next,
            QqbotInboundDispatchNode::FinalizeQqInbound,
            "目标缺失提示已回执收敛",
        ),
        DagEdge::new(
            QqbotInboundDispatchNode::RelayRemoteHttpOrZterm,
            QqbotInboundDispatchBranch::Next,
            QqbotInboundDispatchNode::FinalizeQqInbound,
            "跨机转发完成收敛",
        ),
        DagEdge::new(
            QqbotInboundDispatchNode::AssembleLocalPromptAndMedia,
            QqbotInboundDispatchBranch::Next,
            QqbotInboundDispatchNode::DeliverLocalChatAndBroadcast,
            "提示词与多模态图片装配就绪",
        ),
        DagEdge::new(
            QqbotInboundDispatchNode::DeliverLocalChatAndBroadcast,
            QqbotInboundDispatchBranch::Next,
            QqbotInboundDispatchNode::FinalizeQqInbound,
            "本地投递与事件广播完成收敛",
        ),
    ],
};

fn export_subject_chip_json(chip_name: &str, subject_id: &str, steps: &[ChipStepMeta]) -> Value {
    let mut mermaid = String::from("flowchart TD\n");
    for s in steps {
        mermaid.push_str(&format!(
            "    {}[\"{}<br/>{} -> {}\"]\n",
            s.name, s.name, s.input_port, s.output_port
        ));
    }
    for pair in steps.windows(2) {
        mermaid.push_str(&format!(
            "    {} -->|{}| {}\n",
            pair[0].name, pair[0].output_port, pair[1].name
        ));
    }
    let steps_json: Vec<Value> = steps
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "inputPort": s.input_port,
                "outputPort": s.output_port,
                "effect": format!("{:?}", s.effect),
            })
        })
        .collect();
    json!({
        "name": chip_name,
        "subject": subject_id,
        "entryPort": steps.first().map(|s| s.input_port).unwrap_or(""),
        "exitPort": steps.last().map(|s| s.output_port).unwrap_or(""),
        "steps": steps_json,
        "mermaid": mermaid,
    })
}

fn all_subject_chip_specs() -> Vec<(&'static str, &'static str, Vec<ChipStepMeta>)> {
    vec![
        (S1_POLICY_GOVERNANCE.name(), "S1_WORKSPACE_GOVERNANCE", S1_POLICY_GOVERNANCE.inspect()),
        (S2_BUG_CREATE.name(), "S2_ARCHIVE", S2_BUG_CREATE.inspect()),
        (S2_BUG_TRANSITION.name(), "S2_ARCHIVE", S2_BUG_TRANSITION.inspect()),
        (S2_BUG_DISPATCH.name(), "S2_ARCHIVE", S2_BUG_DISPATCH.inspect()),
        (S3_TICKET_CREATE_ADMISSION.name(), "S3_COMMITMENT", S3_TICKET_CREATE_ADMISSION.inspect()),
        (S3_TICKET_DISPATCH.name(), "S3_COMMITMENT", S3_TICKET_DISPATCH.inspect()),
        (S3_TICKET_SETTLEMENT.name(), "S3_COMMITMENT", S3_TICKET_SETTLEMENT.inspect()),
        (S4_TASK_CREATE_ADMISSION.name(), "S4_EXECUTION", S4_TASK_CREATE_ADMISSION.inspect()),
        (S4_TASK_WAKEUP.name(), "S4_EXECUTION", S4_TASK_WAKEUP.inspect()),
        (S4_TASK_MUTATION.name(), "S4_EXECUTION", S4_TASK_MUTATION.inspect()),
        (S5_TOOL_EXEC_GATE.name(), "S5_TURN_VERIFICATION", S5_TOOL_EXEC_GATE.inspect()),
        (S5_STREAM_STEP_ROUTE.name(), "S5_TURN_VERIFICATION", S5_STREAM_STEP_ROUTE.inspect()),
        (S5_REVIEW_ACCEPTANCE.name(), "S5_TURN_VERIFICATION", S5_REVIEW_ACCEPTANCE.inspect()),
        (S6_ESCALATION_TRIAGE.name(), "S6_ESCALATION_INTAKE", S6_ESCALATION_TRIAGE.inspect()),
        (S6_INBOX_INTAKE.name(), "S6_ESCALATION_INTAKE", S6_INBOX_INTAKE.inspect()),
    ]
}

/// Exports remaining L0/L3 executable DAG tables and all `CompositeChip` pipelines (`S1..S6`).
pub fn export_runtime_dag_tables_json() -> Value {
    let subject_chips: Vec<Value> = all_subject_chip_specs()
        .into_iter()
        .map(|(name, subject, steps)| export_subject_chip_json(name, subject, &steps))
        .collect();
    json!({
        "ok": true,
        "engine": "dag_table_sese_v1",
        "tables": [
            export_dag_json(&WORKSPACE_CREATE_DAG),
            export_dag_json(&WATCHDOG_ANOMALY_SWEEP_DAG),
            export_dag_json(&MEMORY_APPROVAL_SETTLEMENT_DAG),
            export_dag_json(&QQBOT_INBOUND_DISPATCH_DAG),
        ],
        "subjectChips": subject_chips,
    })
}

// ---------------------------------------------------------------------------
// 3. Live-Modifiable Permission & Approval Policy Overlay
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRouteOverrideRule {
    pub role: ConsoleAgentRole,
    pub trigger: ApprovalTrigger,
    pub route: ApprovalRouteTarget,
    pub requires_human: bool,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPolicyOverride {
    /// Project-scoped workspace sandbox exemption overrides per `ConsoleAgentRole`.
    #[serde(default)]
    pub role_sandbox_unrestricted: BTreeMap<String, bool>,
    /// Project-scoped `writeScope` sandbox extension overrides per `RoleProfileId`.
    #[serde(default)]
    pub role_write_scope_extends_sandbox: BTreeMap<String, bool>,
    /// Project-scoped `(role, trigger) -> (route, requires_human)` routing overrides.
    #[serde(default)]
    pub approval_route_overrides: Vec<ApprovalRouteOverrideRule>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub updated_by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyMutationScope<'a> {
    Global,
    Project(&'a str),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimePolicyTableOverride {
    /// Dynamically override workspace sandbox exemption per `ConsoleAgentRole`
    /// (key: `ceo` | `explicit` | `implicit` | `memory` | `patrol` | `auditor`).
    #[serde(default)]
    pub role_sandbox_unrestricted: BTreeMap<String, bool>,
    /// Dynamically override whether `writeScope` extends sandbox per `RoleProfileId`
    /// (key: snake_case `RoleProfileId`, e.g. `worker`, `implicit`, `planner`).
    #[serde(default)]
    pub role_write_scope_extends_sandbox: BTreeMap<String, bool>,
    /// Dynamically override `(role, trigger) -> (route, requires_human)` routing entries.
    #[serde(default)]
    pub approval_route_overrides: Vec<ApprovalRouteOverrideRule>,
    /// Per-project dynamic policy overrides managed by each project's Explicit Agent (or CEO).
    #[serde(default)]
    pub project_overrides: BTreeMap<String, ProjectPolicyOverride>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub updated_by: Option<String>,
}

fn role_key(role: ConsoleAgentRole) -> &'static str {
    match role {
        ConsoleAgentRole::Ceo => "ceo",
        ConsoleAgentRole::Explicit => "explicit",
        ConsoleAgentRole::Implicit => "implicit",
        ConsoleAgentRole::Memory => "memory",
        ConsoleAgentRole::Patrol => "patrol",
        ConsoleAgentRole::Auditor => "auditor",
    }
}

fn parse_role_key(key: &str) -> Result<ConsoleAgentRole, String> {
    match key {
        "ceo" => Ok(ConsoleAgentRole::Ceo),
        "explicit" => Ok(ConsoleAgentRole::Explicit),
        "implicit" => Ok(ConsoleAgentRole::Implicit),
        "memory" => Ok(ConsoleAgentRole::Memory),
        "patrol" => Ok(ConsoleAgentRole::Patrol),
        "auditor" => Ok(ConsoleAgentRole::Auditor),
        other => Err(format!("unknown ConsoleAgentRole key `{other}`")),
    }
}

fn profile_key(profile: RoleProfileId) -> String {
    serde_json::to_value(profile)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default()
}

fn parse_profile_key(key: &str) -> Result<RoleProfileId, String> {
    serde_json::from_value(Value::String(key.to_string()))
        .map_err(|_| format!("unknown RoleProfileId key `{key}`"))
}

fn validate_policy_fields(
    scope_label: &str,
    role_sandbox_unrestricted: &BTreeMap<String, bool>,
    role_write_scope_extends_sandbox: &BTreeMap<String, bool>,
    approval_route_overrides: &[ApprovalRouteOverrideRule],
) -> Result<(), String> {
    for key in role_sandbox_unrestricted.keys() {
        parse_role_key(key).map_err(|e| format!("{scope_label}: {e}"))?;
    }
    for key in role_write_scope_extends_sandbox.keys() {
        parse_profile_key(key).map_err(|e| format!("{scope_label}: {e}"))?;
    }
    for (idx, rule) in approval_route_overrides.iter().enumerate() {
        if rule.trigger == ApprovalTrigger::DestructiveCapability
            && rule.route == ApprovalRouteTarget::SelfDecideNoApproval
        {
            return Err(format!(
                "{scope_label}.approvalRouteOverrides[{idx}]: DestructiveCapability cannot be overridden to self_decide_no_approval"
            ));
        }
        if approval_route_overrides[idx + 1..]
            .iter()
            .any(|other| other.role == rule.role && other.trigger == rule.trigger)
        {
            return Err(format!(
                "{scope_label}.approvalRouteOverrides[{idx}]: duplicate override for ({:?}, {:?})",
                rule.role, rule.trigger
            ));
        }
    }
    Ok(())
}

fn validate_worker_write_scope_extension(
    scope_label: &str,
    role_write_scope_extends_sandbox: &BTreeMap<String, bool>,
) -> Result<(), String> {
    let worker_key = profile_key(RoleProfileId::Worker);
    if role_write_scope_extends_sandbox
        .get(&worker_key)
        .copied()
        .unwrap_or(false)
    {
        return Err(format!(
            "{scope_label}.roleWriteScopeExtendsSandbox[worker]: Worker writeScope cannot extend the workspace sandbox"
        ));
    }
    Ok(())
}

/// Fail-closed validation for a single project's dynamic policy override.
pub fn validate_project_policy_override(
    project_id: &str,
    ov: &ProjectPolicyOverride,
) -> Result<(), String> {
    let pid = project_id.trim();
    if pid.is_empty() || pid == ha_types::DEFAULT_GLOBAL_PROJECT_ID {
        return Err(format!("invalid project policy target `{project_id}`"));
    }
    validate_policy_fields(
        &format!("projectOverrides[{pid}]"),
        &ov.role_sandbox_unrestricted,
        &ov.role_write_scope_extends_sandbox,
        &ov.approval_route_overrides,
    )?;
    validate_worker_write_scope_extension(
        &format!("projectOverrides[{pid}]"),
        &ov.role_write_scope_extends_sandbox,
    )
}

/// Scope-bound authority guard driven by `ROLE_SCOPE_AND_TOOL_TABLE`:
/// - `CEO` (`FullGlobalAndProject`): may mutate `Global` and any `Project(pid)`.
/// - `Explicit` (`ProjectLocal` + `can_approve_internal`): may mutate ONLY its own `Project(pid)`.
/// - All other roles: Fail-Closed denied.
pub fn authorize_policy_table_mutation(
    actor_role: ConsoleAgentRole,
    actor_project_id: Option<&str>,
    target_scope: PolicyMutationScope<'_>,
) -> Result<(), String> {
    let profile = resolve_role_profile_id(actor_role, None, false, false);
    let rule = lookup_role_scope_and_tool(profile);
    match rule.tool_config_authority {
        ToolConfigAuthority::FullGlobalAndProject => Ok(()),
        ToolConfigAuthority::ProjectLocal if rule.can_approve_internal => match target_scope {
            PolicyMutationScope::Global => Err(
                "项目显式 Agent 仅可管理本项目的权限策略表，无权修改全局策略表（全局权限归 CEO）"
                    .to_string(),
            ),
            PolicyMutationScope::Project(target_pid) => {
                let target_pid = target_pid.trim();
                let own_pid = actor_project_id.map(str::trim).filter(|s| !s.is_empty());
                if target_pid.is_empty() {
                    return Err("target projectId 不能为空".to_string());
                }
                if own_pid == Some(target_pid) {
                    Ok(())
                } else {
                    Err(format!(
                        "越权拒绝：当前显式 Agent 仅归属项目 `{}`，无权修改项目 `{target_pid}` 的访问权限",
                        own_pid.unwrap_or("<unknown>")
                    ))
                }
            }
        },
        _ => Err(format!(
            "角色 {:?} 无动态修改权限策略表的权限（仅 CEO 可改全局/跨项目，项目显式 Agent 可改本项目）",
            actor_role
        )),
    }
}

/// Fail-closed validation for dynamic runtime policy table updates.
/// Rejects unknown role/profile keys, duplicate `(role, trigger)` overrides, or
/// overriding `DestructiveCapability` to `SelfDecideNoApproval` (hard safety invariant).
pub fn validate_runtime_policy_override(ov: &RuntimePolicyTableOverride) -> Result<(), String> {
    validate_policy_fields(
        "global",
        &ov.role_sandbox_unrestricted,
        &ov.role_write_scope_extends_sandbox,
        &ov.approval_route_overrides,
    )?;
    validate_worker_write_scope_extension("global", &ov.role_write_scope_extends_sandbox)?;
    for (pid, pov) in &ov.project_overrides {
        validate_project_policy_override(pid, pov)?;
    }
    Ok(())
}

fn project_policy<'a>(
    project_id: Option<&str>, overrides: &'a RuntimePolicyTableOverride,
) -> Option<&'a ProjectPolicyOverride> {
    project_id.map(str::trim).filter(|s| !s.is_empty())
        .and_then(|id| overrides.project_overrides.get(id))
}

fn policy_flag(project: Option<&bool>, global: Option<&bool>, baseline: bool) -> bool {
    let layers = [project, global, Some(&baseline)];
    *crate::table_rows::ordered(&layers, |value| value.is_some())
        .copied().flatten().expect("compiled policy baseline")
}

/// Resolves whether a role bypasses workspace path sandbox, applying project override ->
/// global override -> compiled baseline in strict precedence order.
pub fn resolve_effective_role_sandbox_unrestricted_for_project(
    role: ConsoleAgentRole,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    let rk = role_key(role);
    policy_flag(
        project_policy(project_id, overrides).and_then(|p| p.role_sandbox_unrestricted.get(rk)),
        overrides.role_sandbox_unrestricted.get(rk),
        is_role_workspace_sandbox_unrestricted(role),
    )
}

/// Resolves whether a role bypasses workspace path sandbox (global scope).
pub fn resolve_effective_role_sandbox_unrestricted(
    role: ConsoleAgentRole,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    resolve_effective_role_sandbox_unrestricted_for_project(role, None, overrides)
}

/// Resolves whether `writeScope` extends sandbox roots, applying project override ->
/// global override -> compiled baseline in strict precedence order.
pub fn resolve_effective_write_scope_extends_sandbox_for_project(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    let profile = resolve_role_profile_id(role, subagent_role, is_design_agent, false);
    if profile == RoleProfileId::Worker {
        return false;
    }
    let pk = profile_key(profile);
    policy_flag(
        project_policy(project_id, overrides).and_then(|p| p.role_write_scope_extends_sandbox.get(&pk)),
        overrides.role_write_scope_extends_sandbox.get(&pk),
        should_extend_sandbox_with_write_scope(role, subagent_role, is_design_agent),
    )
}

/// Resolves whether `writeScope` extends sandbox roots (global scope).
pub fn resolve_effective_write_scope_extends_sandbox(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    resolve_effective_write_scope_extends_sandbox_for_project(
        role,
        subagent_role,
        is_design_agent,
        None,
        overrides,
    )
}

/// Resolves `(ApprovalRouteTarget, requires_human)` for `(role, trigger)`, applying project override ->
/// global override -> compiled baseline.
pub fn resolve_effective_approval_route_for_project(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> (ApprovalRouteTarget, bool) {
    let project = project_policy(project_id, overrides);
    let lookup = |rules: &[ApprovalRouteOverrideRule]| {
        appsdk_table_engine::find_rule(rules, |r| r.role == role && r.trigger == trigger)
            .map(|row| row.map(|r| (r.route, r.requires_human)))
    };
    let layers = [
        lookup(project.map_or(&[], |p| p.approval_route_overrides.as_slice())),
        lookup(&overrides.approval_route_overrides),
        Ok(lookup_approval_policy(role, trigger).map(|r| (r.route, r.requires_human))),
    ];
    crate::table_rows::ordered(&layers, |layer| !matches!(layer, Ok(None)))
        .and_then(|layer| layer.ok().flatten())
        .unwrap_or((ApprovalRouteTarget::Forbidden, false))
}

/// Resolves `(ApprovalRouteTarget, requires_human)` for `(role, trigger)` (global scope).
pub fn resolve_effective_approval_route(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
    overrides: &RuntimePolicyTableOverride,
) -> (ApprovalRouteTarget, bool) {
    resolve_effective_approval_route_for_project(role, trigger, None, overrides)
}

/// Exports the combined compiled baseline + live runtime policy overrides.
pub fn export_effective_policy_table_json(overrides: &RuntimePolicyTableOverride) -> Value {
    json!({
        "ok": true,
        "baseline": export_approval_authority_matrix_json(),
        "runtimeOverrides": overrides,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsm::dag_engine::validate_dag_table;

    #[test]
    fn runtime_executable_dags_pass_sese_validation() {
        validate_dag_table(&WORKSPACE_CREATE_DAG)
            .expect("WORKSPACE_CREATE_DAG must be valid SESE");
        validate_dag_table(&WATCHDOG_ANOMALY_SWEEP_DAG)
            .expect("WATCHDOG_ANOMALY_SWEEP_DAG must be valid SESE");
        validate_dag_table(&MEMORY_APPROVAL_SETTLEMENT_DAG)
            .expect("MEMORY_APPROVAL_SETTLEMENT_DAG must be valid SESE");
        validate_dag_table(&QQBOT_INBOUND_DISPATCH_DAG)
            .expect("QQBOT_INBOUND_DISPATCH_DAG must be valid SESE");

        for (name, _subject, steps) in all_subject_chip_specs() {
            crate::chip::verify_port_wiring(&steps)
                .unwrap_or_else(|e| panic!("subject chip {name} port wiring failed: {e}"));
        }

        let exported = export_runtime_dag_tables_json();
        assert_eq!(exported["tables"].as_array().map(|a| a.len()), Some(4));
        assert_eq!(
            exported["subjectChips"].as_array().map(|a| a.len()),
            Some(15)
        );
    }

    #[test]
    fn runtime_policy_override_dynamically_updates_sandbox_and_rejects_unsafe_rules() {
        let mut ov = RuntimePolicyTableOverride::default();
        assert!(!resolve_effective_role_sandbox_unrestricted(
            ConsoleAgentRole::Implicit,
            &ov
        ));
        ov.role_sandbox_unrestricted
            .insert("implicit".to_string(), true);
        validate_runtime_policy_override(&ov).expect("valid role override must pass");
        assert!(resolve_effective_role_sandbox_unrestricted(
            ConsoleAgentRole::Implicit,
            &ov
        ));
        let local = ov.project_overrides.entry("local".into()).or_default();
        local.role_sandbox_unrestricted.insert("implicit".into(), false);
        assert!(!resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit, Some("local"), &ov,
        ));
        assert!(resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit, Some("other"), &ov,
        ));

        // Unknown role must fail closed.
        let mut bad_role = RuntimePolicyTableOverride::default();
        bad_role
            .role_sandbox_unrestricted
            .insert("nonexistent_role".to_string(), true);
        assert!(validate_runtime_policy_override(&bad_role).is_err());

        // DestructiveCapability cannot be bypassed via runtime override.
        let bad_destructive = RuntimePolicyTableOverride {
            approval_route_overrides: vec![ApprovalRouteOverrideRule {
                role: ConsoleAgentRole::Implicit,
                trigger: ApprovalTrigger::DestructiveCapability,
                route: ApprovalRouteTarget::SelfDecideNoApproval,
                requires_human: false,
                rationale: "attempt bypass".to_string(),
            }],
            ..Default::default()
        };
        assert!(validate_runtime_policy_override(&bad_destructive).is_err());
    }

    #[test]
    fn worker_write_scope_override_cannot_extend_sandbox_globally_or_per_project() {
        let worker_profile = resolve_role_profile_id(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false,
            false,
        );
        let worker_key = profile_key(worker_profile);

        let mut global_override = RuntimePolicyTableOverride::default();
        global_override
            .role_write_scope_extends_sandbox
            .insert(worker_key.clone(), true);
        assert!(validate_runtime_policy_override(&global_override).is_err());
        assert!(!resolve_effective_write_scope_extends_sandbox_for_project(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false,
            Some("p1"),
            &global_override,
        ));

        let mut project_override = RuntimePolicyTableOverride::default();
        let mut project_policy = ProjectPolicyOverride::default();
        project_policy
            .role_write_scope_extends_sandbox
            .insert(worker_key, true);
        assert!(validate_project_policy_override("p1", &project_policy).is_err());
        project_override
            .project_overrides
            .insert("p1".into(), project_policy);
        assert!(!resolve_effective_write_scope_extends_sandbox_for_project(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false,
            Some("p1"),
            &project_override,
        ));
    }

    #[test]
    fn scope_bound_policy_mutation_authority_enforces_ceo_global_and_explicit_own_project() {
        // CEO has Global + any project authority
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Ceo,
            Some("global"),
            PolicyMutationScope::Global,
        )
        .is_ok());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Ceo,
            Some("global"),
            PolicyMutationScope::Project("mac-wechat-auto"),
        )
        .is_ok());

        // Project Explicit Agent can ONLY manage its own project
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Project("mac-wechat-auto"),
        )
        .is_ok());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Global,
        )
        .is_err());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Project("humanagent"),
        )
        .is_err());

        // Implicit / Patrol / Memory / Auditor cannot mutate policy tables
        for denied_role in [
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Patrol,
            ConsoleAgentRole::Memory,
            ConsoleAgentRole::Auditor,
        ] {
            assert!(authorize_policy_table_mutation(
                denied_role,
                Some("mac-wechat-auto"),
                PolicyMutationScope::Project("mac-wechat-auto"),
            )
            .is_err());
        }

        // Project override takes precedence over global override for that project only
        let mut ov = RuntimePolicyTableOverride::default();
        ov.role_sandbox_unrestricted
            .insert("implicit".to_string(), false);
        let mut proj_ov = ProjectPolicyOverride::default();
        proj_ov
            .role_sandbox_unrestricted
            .insert("implicit".to_string(), true);
        ov.project_overrides
            .insert("mac-wechat-auto".to_string(), proj_ov);
        assert!(resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit,
            Some("mac-wechat-auto"),
            &ov
        ));
        assert!(!resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit,
            Some("other-project"),
            &ov
        ));
    }
}
