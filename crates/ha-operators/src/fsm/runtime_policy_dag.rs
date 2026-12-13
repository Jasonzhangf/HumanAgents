//! Executable Runtime DAG Tables & Live-Modifiable Permission Policy Overlay.
//!
//! Two complementary capabilities live here:
//! 1. Executable SESE DAG wiring tables (`TOOL_EXEC_GATE_DAG`, `TASK_CREATE_DISPATCH_DAG`):
//!    runtime orchestration literally executes by walking these tables via `dag_engine`, and
//!    `export_runtime_dag_tables_json()` exports the exact same tables as JSON + Mermaid.
//! 2. `RuntimePolicyTableOverride`: structured, fail-closed runtime overlay on top of
//!    `ROLE_SCOPE_AND_TOOL_TABLE` and `APPROVAL_AUTHORITY_TABLE` so authorized runtimes or
//!    operators can dynamically adjust sandbox/permission/approval routing by updating the table
//!    without recompiling or restarting.

use super::approval_policy_op::{
    export_approval_authority_matrix_json, is_role_workspace_sandbox_unrestricted,
    lookup_approval_policy, lookup_role_scope_and_tool, resolve_role_profile_id,
    should_extend_sandbox_with_write_scope, ApprovalRouteTarget, ApprovalTrigger, RoleProfileId,
    ToolConfigAuthority,
};
use super::dag_engine::{export_dag_json, DagEdge, DagNodeMeta, DagTable};
use ha_types::{ConsoleAgentRole, SubagentRole};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// 1. Executable DAG Table: Tool Execution Gate (`TOOL_EXEC_GATE_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecGateNode {
    AssembleSandbox,
    AuthorizeCalls,
    PlanBatches,
    FinalizeGate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecGateBranch {
    Next,
    HasAuthorized,
    AllDenied,
}

/// @table:dag object=ToolExecGate module=turn_loop
pub const TOOL_EXEC_GATE_DAG: DagTable<ToolExecGateNode, ToolExecGateBranch> = DagTable {
    id: "tool_exec_gate",
    title: "工具门禁与沙盒装配可执行 DAG",
    entry: ToolExecGateNode::AssembleSandbox,
    exit: ToolExecGateNode::FinalizeGate,
    nodes: &[
        DagNodeMeta::new(
            ToolExecGateNode::AssembleSandbox,
            "assemble_sandbox",
            "装配实时沙盒、动态权限表与 Worktree 注册白名单",
        ),
        DagNodeMeta::new(
            ToolExecGateNode::AuthorizeCalls,
            "authorize_calls",
            "按角色工具白名单与写域边界逐项授权",
        ),
        DagNodeMeta::new(
            ToolExecGateNode::PlanBatches,
            "plan_batches",
            "规划只读并发与有副作用串行批次",
        ),
        DagNodeMeta::new(
            ToolExecGateNode::FinalizeGate,
            "finalize_gate",
            "输出门禁计划与拒绝回执（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            ToolExecGateNode::AssembleSandbox,
            ToolExecGateBranch::Next,
            ToolExecGateNode::AuthorizeCalls,
            "沙盒上下文就绪",
        ),
        DagEdge::new(
            ToolExecGateNode::AuthorizeCalls,
            ToolExecGateBranch::HasAuthorized,
            ToolExecGateNode::PlanBatches,
            "存在获准工具调用",
        ),
        DagEdge::new(
            ToolExecGateNode::AuthorizeCalls,
            ToolExecGateBranch::AllDenied,
            ToolExecGateNode::FinalizeGate,
            "全部拒绝直接收敛",
        ),
        DagEdge::new(
            ToolExecGateNode::PlanBatches,
            ToolExecGateBranch::Next,
            ToolExecGateNode::FinalizeGate,
            "批次规划完成",
        ),
    ],
};

// ---------------------------------------------------------------------------
// 2. Executable DAG Table: Task Create & Dispatch (`TASK_CREATE_DISPATCH_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskCreateNode {
    ValidateInboundTrust,
    ValidateTicketCoupling,
    RouteSession,
    PersistAndRegisterWorktree,
    EnqueueOrIdle,
    FinalizeCreate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskCreateBranch {
    Next,
    ReuseExisting,
    CreateNew,
    Rejected,
}

/// @table:dag object=TaskCreateDispatch module=task_lifecycle
pub const TASK_CREATE_DISPATCH_DAG: DagTable<TaskCreateNode, TaskCreateBranch> = DagTable {
    id: "task_create_dispatch",
    title: "任务创建、权限登记与会话路由可执行 SESE DAG",
    entry: TaskCreateNode::ValidateInboundTrust,
    exit: TaskCreateNode::FinalizeCreate,
    nodes: &[
        DagNodeMeta::new(
            TaskCreateNode::ValidateInboundTrust,
            "validate_inbound_trust",
            "外部信任边界与角色准入校验",
        ),
        DagNodeMeta::new(
            TaskCreateNode::ValidateTicketCoupling,
            "validate_ticket_coupling",
            "Ticket 类别与 Task 类型耦合及写域租约校验",
        ),
        DagNodeMeta::new(
            TaskCreateNode::RouteSession,
            "route_session",
            "显式主会话 / 隐式三步路由复用判定",
        ),
        DagNodeMeta::new(
            TaskCreateNode::PersistAndRegisterWorktree,
            "persist_and_register_worktree",
            "派生深度/并发上限门禁、落盘任务事件并注册 Worktree 权限",
        ),
        DagNodeMeta::new(
            TaskCreateNode::EnqueueOrIdle,
            "enqueue_or_idle",
            "派发调度入队并刷新任务投影",
        ),
        DagNodeMeta::new(
            TaskCreateNode::FinalizeCreate,
            "finalize_create",
            "统一收敛返回投影任务或结构化拒绝错误（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            TaskCreateNode::ValidateInboundTrust,
            TaskCreateBranch::Next,
            TaskCreateNode::ValidateTicketCoupling,
            "入站放行",
        ),
        DagEdge::new(
            TaskCreateNode::ValidateInboundTrust,
            TaskCreateBranch::Rejected,
            TaskCreateNode::FinalizeCreate,
            "入站越权拒绝汇聚",
        ),
        DagEdge::new(
            TaskCreateNode::ValidateTicketCoupling,
            TaskCreateBranch::Next,
            TaskCreateNode::RouteSession,
            "票据与写域校验通过",
        ),
        DagEdge::new(
            TaskCreateNode::ValidateTicketCoupling,
            TaskCreateBranch::Rejected,
            TaskCreateNode::FinalizeCreate,
            "类别耦合或写域拒绝汇聚",
        ),
        DagEdge::new(
            TaskCreateNode::RouteSession,
            TaskCreateBranch::ReuseExisting,
            TaskCreateNode::FinalizeCreate,
            "命中既有会话复用",
        ),
        DagEdge::new(
            TaskCreateNode::RouteSession,
            TaskCreateBranch::CreateNew,
            TaskCreateNode::PersistAndRegisterWorktree,
            "新建任务实例",
        ),
        DagEdge::new(
            TaskCreateNode::RouteSession,
            TaskCreateBranch::Rejected,
            TaskCreateNode::FinalizeCreate,
            "会话复用异常汇聚",
        ),
        DagEdge::new(
            TaskCreateNode::PersistAndRegisterWorktree,
            TaskCreateBranch::Next,
            TaskCreateNode::EnqueueOrIdle,
            "落盘与权限登记完成",
        ),
        DagEdge::new(
            TaskCreateNode::PersistAndRegisterWorktree,
            TaskCreateBranch::Rejected,
            TaskCreateNode::FinalizeCreate,
            "深度/上限或落盘拒绝汇聚",
        ),
        DagEdge::new(
            TaskCreateNode::EnqueueOrIdle,
            TaskCreateBranch::Next,
            TaskCreateNode::FinalizeCreate,
            "调度完成",
        ),
        DagEdge::new(
            TaskCreateNode::EnqueueOrIdle,
            TaskCreateBranch::Rejected,
            TaskCreateNode::FinalizeCreate,
            "入队拒绝汇聚",
        ),
    ],
};

// ---------------------------------------------------------------------------
// 2b. Executable DAG Table: Agent Tool `task.create` Dispatch (`AGENT_TASK_DISPATCH_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTaskDispatchNode {
    ValidateCallerAndScope,
    CheckDedupeAndCircuitBreaker,
    ResolveBugAndTicketBinding,
    PlanDeliveryOrCreate,
    FinalizeAgentDispatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTaskDispatchBranch {
    Next,
    ReusedDuplicate,
    SteerPlanned,
    Rejected,
}

/// @table:dag object=AgentTaskDispatch module=dispatch_task_create
pub const AGENT_TASK_DISPATCH_DAG: DagTable<AgentTaskDispatchNode, AgentTaskDispatchBranch> =
    DagTable {
        id: "agent_task_dispatch",
        title: "Agent task.create 派发门禁、熔断去重与绑票可执行 SESE DAG",
        entry: AgentTaskDispatchNode::ValidateCallerAndScope,
        exit: AgentTaskDispatchNode::FinalizeAgentDispatch,
        nodes: &[
            DagNodeMeta::new(
                AgentTaskDispatchNode::ValidateCallerAndScope,
                "validate_caller_and_scope",
                "角色子任务权限、跨项目封装红线与只读角色写域净化",
            ),
            DagNodeMeta::new(
                AgentTaskDispatchNode::CheckDedupeAndCircuitBreaker,
                "check_dedupe_and_circuit_breaker",
                "同名活跃子任务幂等复用、Reviewer 并发去重与 2 轮打回熔断",
            ),
            DagNodeMeta::new(
                AgentTaskDispatchNode::ResolveBugAndTicketBinding,
                "resolve_bug_and_ticket_binding",
                "校验 bugIds 契约并经 TICKET_BINDING_POLICY_TABLE 绑定或铸造工单",
            ),
            DagNodeMeta::new(
                AgentTaskDispatchNode::PlanDeliveryOrCreate,
                "plan_delivery_or_create",
                "规划 steer 抢占、queue 依赖串联或委托 TASK_CREATE_DISPATCH_DAG 创建",
            ),
            DagNodeMeta::new(
                AgentTaskDispatchNode::FinalizeAgentDispatch,
                "finalize_agent_dispatch",
                "统一输出派发计划或带允许下一步的结构化拒绝（单出口）",
            ),
        ],
        edges: &[
            DagEdge::new(
                AgentTaskDispatchNode::ValidateCallerAndScope,
                AgentTaskDispatchBranch::Next,
                AgentTaskDispatchNode::CheckDedupeAndCircuitBreaker,
                "角色与作用域合法",
            ),
            DagEdge::new(
                AgentTaskDispatchNode::ValidateCallerAndScope,
                AgentTaskDispatchBranch::Rejected,
                AgentTaskDispatchNode::FinalizeAgentDispatch,
                "角色或跨项目越界拒绝汇聚",
            ),
            DagEdge::new(
                AgentTaskDispatchNode::CheckDedupeAndCircuitBreaker,
                AgentTaskDispatchBranch::Next,
                AgentTaskDispatchNode::ResolveBugAndTicketBinding,
                "未命中重复且未触发熔断",
            ),
            DagEdge::new(
                AgentTaskDispatchNode::CheckDedupeAndCircuitBreaker,
                AgentTaskDispatchBranch::ReusedDuplicate,
                AgentTaskDispatchNode::FinalizeAgentDispatch,
                "复用已有同名活跃子任务收敛",
            ),
            DagEdge::new(
                AgentTaskDispatchNode::CheckDedupeAndCircuitBreaker,
                AgentTaskDispatchBranch::Rejected,
                AgentTaskDispatchNode::FinalizeAgentDispatch,
                "2 轮审查熔断或并发去重拒绝汇聚",
            ),
            DagEdge::new(
                AgentTaskDispatchNode::ResolveBugAndTicketBinding,
                AgentTaskDispatchBranch::Next,
                AgentTaskDispatchNode::PlanDeliveryOrCreate,
                "单号与工单绑定就绪",
            ),
            DagEdge::new(
                AgentTaskDispatchNode::ResolveBugAndTicketBinding,
                AgentTaskDispatchBranch::Rejected,
                AgentTaskDispatchNode::FinalizeAgentDispatch,
                "缺少分类/单号或三层耦合拒绝汇聚",
            ),
            DagEdge::new(
                AgentTaskDispatchNode::PlanDeliveryOrCreate,
                AgentTaskDispatchBranch::SteerPlanned,
                AgentTaskDispatchNode::FinalizeAgentDispatch,
                "命中运行中目标转向计划收敛",
            ),
            DagEdge::new(
                AgentTaskDispatchNode::PlanDeliveryOrCreate,
                AgentTaskDispatchBranch::Next,
                AgentTaskDispatchNode::FinalizeAgentDispatch,
                "创建与工单状态推进完成收敛",
            ),
            DagEdge::new(
                AgentTaskDispatchNode::PlanDeliveryOrCreate,
                AgentTaskDispatchBranch::Rejected,
                AgentTaskDispatchNode::FinalizeAgentDispatch,
                "底层创建拒绝汇聚",
            ),
        ],
    };

// ---------------------------------------------------------------------------
// 2c. Executable DAG Table: Task Wakeup (`TASK_WAKEUP_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskWakeupNode {
    CheckWakeable,
    ReopenTerminal,
    AppendInputAndRefresh,
    EnqueueOrActive,
    FinalizeWakeup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskWakeupBranch {
    NotWakeable,
    NeedsReopen,
    AlreadyLive,
    Next,
}

/// @table:dag object=TaskWakeup module=task_lifecycle
pub const TASK_WAKEUP_DAG: DagTable<TaskWakeupNode, TaskWakeupBranch> = DagTable {
    id: "task_wakeup",
    title: "定时/票据回调任务唤醒可执行 DAG（防 Succeeded 静默卡死）",
    entry: TaskWakeupNode::CheckWakeable,
    exit: TaskWakeupNode::FinalizeWakeup,
    nodes: &[
        DagNodeMeta::new(
            TaskWakeupNode::CheckWakeable,
            "check_wakeable",
            "检查归档/关闭与终态（区分活态与需 Reopen 终态）",
        ),
        DagNodeMeta::new(
            TaskWakeupNode::ReopenTerminal,
            "reopen_terminal",
            "按 TaskFSM 追加 task.reopened 解除终态",
        ),
        DagNodeMeta::new(
            TaskWakeupNode::AppendInputAndRefresh,
            "append_input_and_refresh",
            "追加 task.input / progressNote 并刷新快照",
        ),
        DagNodeMeta::new(
            TaskWakeupNode::EnqueueOrActive,
            "enqueue_or_active",
            "经 TaskOp::Enqueue 入队并触发调度",
        ),
        DagNodeMeta::new(
            TaskWakeupNode::FinalizeWakeup,
            "finalize_wakeup",
            "返回唤醒结果（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            TaskWakeupNode::CheckWakeable,
            TaskWakeupBranch::NotWakeable,
            TaskWakeupNode::FinalizeWakeup,
            "已归档或已关闭不唤醒",
        ),
        DagEdge::new(
            TaskWakeupNode::CheckWakeable,
            TaskWakeupBranch::NeedsReopen,
            TaskWakeupNode::ReopenTerminal,
            "终态需先 Reopen",
        ),
        DagEdge::new(
            TaskWakeupNode::CheckWakeable,
            TaskWakeupBranch::AlreadyLive,
            TaskWakeupNode::AppendInputAndRefresh,
            "活态直接注入输入",
        ),
        DagEdge::new(
            TaskWakeupNode::ReopenTerminal,
            TaskWakeupBranch::Next,
            TaskWakeupNode::AppendInputAndRefresh,
            "Reopen 完成",
        ),
        DagEdge::new(
            TaskWakeupNode::AppendInputAndRefresh,
            TaskWakeupBranch::Next,
            TaskWakeupNode::EnqueueOrActive,
            "快照已更新",
        ),
        DagEdge::new(
            TaskWakeupNode::EnqueueOrActive,
            TaskWakeupBranch::Next,
            TaskWakeupNode::FinalizeWakeup,
            "入队或已运行收敛",
        ),
    ],
};

// ---------------------------------------------------------------------------
// 2d. Executable DAG Table: Task Update / Mutate Gate (`TASK_MUTATE_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskMutateNode {
    LoadAndAuthorizeTarget,
    PlanRunningDeliveryOrPatch,
    ValidateStageAndPersistPatch,
    FinalizeTaskMutate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskMutateBranch {
    Next,
    QueuedFollowupCommitted,
    SteerPlanned,
    InPlacePatch,
    Rejected,
}

/// @table:dag object=TaskMutateGate module=dispatch_task_mutate
pub const TASK_MUTATE_DAG: DagTable<TaskMutateNode, TaskMutateBranch> = DagTable {
    id: "task_mutate_gate",
    title: "任务更新、排队去重、转向与阶段门禁可执行 SESE DAG",
    entry: TaskMutateNode::LoadAndAuthorizeTarget,
    exit: TaskMutateNode::FinalizeTaskMutate,
    nodes: &[
        DagNodeMeta::new(
            TaskMutateNode::LoadAndAuthorizeTarget,
            "load_and_authorize_target",
            "加载目标任务并校验作用域与原始需求锚点对齐",
        ),
        DagNodeMeta::new(
            TaskMutateNode::PlanRunningDeliveryOrPatch,
            "plan_running_delivery_or_patch",
            "区分运行中跨任务 queue/steer 投递与原地字段更新",
        ),
        DagNodeMeta::new(
            TaskMutateNode::ValidateStageAndPersistPatch,
            "validate_stage_and_persist_patch",
            "按 TaskFSM 校验终态阶段不可非法复活并落盘更新",
        ),
        DagNodeMeta::new(
            TaskMutateNode::FinalizeTaskMutate,
            "finalize_task_mutate",
            "统一收敛返回更新结果、转向计划或结构化拒绝（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            TaskMutateNode::LoadAndAuthorizeTarget,
            TaskMutateBranch::Next,
            TaskMutateNode::PlanRunningDeliveryOrPatch,
            "目标任务存在且指令已对齐锚点",
        ),
        DagEdge::new(
            TaskMutateNode::LoadAndAuthorizeTarget,
            TaskMutateBranch::Rejected,
            TaskMutateNode::FinalizeTaskMutate,
            "未知任务或越界拒绝汇聚",
        ),
        DagEdge::new(
            TaskMutateNode::PlanRunningDeliveryOrPatch,
            TaskMutateBranch::QueuedFollowupCommitted,
            TaskMutateNode::FinalizeTaskMutate,
            "运行中任务后续排队合并或建单完成",
        ),
        DagEdge::new(
            TaskMutateNode::PlanRunningDeliveryOrPatch,
            TaskMutateBranch::SteerPlanned,
            TaskMutateNode::FinalizeTaskMutate,
            "运行中任务实时转向计划就绪",
        ),
        DagEdge::new(
            TaskMutateNode::PlanRunningDeliveryOrPatch,
            TaskMutateBranch::InPlacePatch,
            TaskMutateNode::ValidateStageAndPersistPatch,
            "原地字段与阶段更新",
        ),
        DagEdge::new(
            TaskMutateNode::PlanRunningDeliveryOrPatch,
            TaskMutateBranch::Rejected,
            TaskMutateNode::FinalizeTaskMutate,
            "排队建单失败汇聚",
        ),
        DagEdge::new(
            TaskMutateNode::ValidateStageAndPersistPatch,
            TaskMutateBranch::Next,
            TaskMutateNode::FinalizeTaskMutate,
            "阶段校验与持久化更新完成",
        ),
        DagEdge::new(
            TaskMutateNode::ValidateStageAndPersistPatch,
            TaskMutateBranch::Rejected,
            TaskMutateNode::FinalizeTaskMutate,
            "终态禁止复活或落盘失败汇聚",
        ),
    ],
};

// ---------------------------------------------------------------------------
// 2e. Executable DAG Table: Ticket Create / Update / Finish (`TICKET_LIFECYCLE_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketLifecycleNode {
    ValidateTicketInputAndScope,
    EvaluateTicketFsmAndGuards,
    CommitTicketMutation,
    FinalizeTicketLifecycle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketLifecycleBranch {
    Next,
    RemotePlanned,
    Rejected,
}

/// @table:dag object=TicketLifecycleGate module=dispatch_ticket
pub const TICKET_LIFECYCLE_DAG: DagTable<TicketLifecycleNode, TicketLifecycleBranch> = DagTable {
    id: "ticket_lifecycle_gate",
    title: "Ticket 创建、状态转移与验收结案门禁可执行 SESE DAG",
    entry: TicketLifecycleNode::ValidateTicketInputAndScope,
    exit: TicketLifecycleNode::FinalizeTicketLifecycle,
    nodes: &[
        DagNodeMeta::new(
            TicketLifecycleNode::ValidateTicketInputAndScope,
            "validate_ticket_input_and_scope",
            "校验必填字段、跨项目显式入口红线与状态参数解析",
        ),
        DagNodeMeta::new(
            TicketLifecycleNode::EvaluateTicketFsmAndGuards,
            "evaluate_ticket_fsm_and_guards",
            "执行 TICKET_KIND_SPEC_TABLE、TICKET_TRANSITIONS 与独立 Review 回执门禁",
        ),
        DagNodeMeta::new(
            TicketLifecycleNode::CommitTicketMutation,
            "commit_ticket_mutation",
            "落盘 tickets.jsonl、联动 Bug 台账并广播或规划跨机器投递",
        ),
        DagNodeMeta::new(
            TicketLifecycleNode::FinalizeTicketLifecycle,
            "finalize_ticket_lifecycle",
            "统一收敛返回 Ticket 投影、远端投递计划或结构化拒绝（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            TicketLifecycleNode::ValidateTicketInputAndScope,
            TicketLifecycleBranch::Next,
            TicketLifecycleNode::EvaluateTicketFsmAndGuards,
            "入参与作用域合法",
        ),
        DagEdge::new(
            TicketLifecycleNode::ValidateTicketInputAndScope,
            TicketLifecycleBranch::Rejected,
            TicketLifecycleNode::FinalizeTicketLifecycle,
            "入参缺失或跨项目越界拒绝汇聚",
        ),
        DagEdge::new(
            TicketLifecycleNode::EvaluateTicketFsmAndGuards,
            TicketLifecycleBranch::Next,
            TicketLifecycleNode::CommitTicketMutation,
            "类别/状态机与 Review 门禁通过",
        ),
        DagEdge::new(
            TicketLifecycleNode::EvaluateTicketFsmAndGuards,
            TicketLifecycleBranch::Rejected,
            TicketLifecycleNode::FinalizeTicketLifecycle,
            "TicketFSM 或验收回执门禁拒绝汇聚",
        ),
        DagEdge::new(
            TicketLifecycleNode::CommitTicketMutation,
            TicketLifecycleBranch::Next,
            TicketLifecycleNode::FinalizeTicketLifecycle,
            "本地工单变更完成收敛",
        ),
        DagEdge::new(
            TicketLifecycleNode::CommitTicketMutation,
            TicketLifecycleBranch::RemotePlanned,
            TicketLifecycleNode::FinalizeTicketLifecycle,
            "跨机器工单信封就绪收敛",
        ),
        DagEdge::new(
            TicketLifecycleNode::CommitTicketMutation,
            TicketLifecycleBranch::Rejected,
            TicketLifecycleNode::FinalizeTicketLifecycle,
            "持久化或守恒校验拒绝汇聚",
        ),
    ],
};

// ---------------------------------------------------------------------------
// 2f. Executable DAG Table: Bug Create / Update / Reopen (`BUG_LIFECYCLE_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BugLifecycleNode {
    ValidateBugInputAndScope,
    EvaluateBugFsmOrDedupe,
    CommitBugMutation,
    FinalizeBugLifecycle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BugLifecycleBranch {
    Next,
    Rejected,
}

/// @table:dag object=BugLifecycleGate module=dispatch_bug
pub const BUG_LIFECYCLE_DAG: DagTable<BugLifecycleNode, BugLifecycleBranch> = DagTable {
    id: "bug_lifecycle_gate",
    title: "Bug/Feature 创建查重、状态转移与活跃票守恒可执行 SESE DAG",
    entry: BugLifecycleNode::ValidateBugInputAndScope,
    exit: BugLifecycleNode::FinalizeBugLifecycle,
    nodes: &[
        DagNodeMeta::new(
            BugLifecycleNode::ValidateBugInputAndScope,
            "validate_bug_input_and_scope",
            "校验目标项目存在性、必填标题/原因与合法 BugStatus 枚举",
        ),
        DagNodeMeta::new(
            BugLifecycleNode::EvaluateBugFsmOrDedupe,
            "evaluate_bug_fsm_or_dedupe",
            "执行同名活跃单防重或经 BUG_TRANSITIONS 校验状态边与未结案 Ticket 守恒",
        ),
        DagNodeMeta::new(
            BugLifecycleNode::CommitBugMutation,
            "commit_bug_mutation",
            "落盘 bugs.jsonl 并广播台账与可用操作投影",
        ),
        DagNodeMeta::new(
            BugLifecycleNode::FinalizeBugLifecycle,
            "finalize_bug_lifecycle",
            "统一收敛返回 Bug 投影或结构化拒绝（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            BugLifecycleNode::ValidateBugInputAndScope,
            BugLifecycleBranch::Next,
            BugLifecycleNode::EvaluateBugFsmOrDedupe,
            "入参与项目合法",
        ),
        DagEdge::new(
            BugLifecycleNode::ValidateBugInputAndScope,
            BugLifecycleBranch::Rejected,
            BugLifecycleNode::FinalizeBugLifecycle,
            "入参或目标项目非法拒绝汇聚",
        ),
        DagEdge::new(
            BugLifecycleNode::EvaluateBugFsmOrDedupe,
            BugLifecycleBranch::Next,
            BugLifecycleNode::CommitBugMutation,
            "查重或 BugFSM 门禁通过",
        ),
        DagEdge::new(
            BugLifecycleNode::EvaluateBugFsmOrDedupe,
            BugLifecycleBranch::Rejected,
            BugLifecycleNode::FinalizeBugLifecycle,
            "重复建单或活跃 Ticket 阻断关闭汇聚",
        ),
        DagEdge::new(
            BugLifecycleNode::CommitBugMutation,
            BugLifecycleBranch::Next,
            BugLifecycleNode::FinalizeBugLifecycle,
            "台账提交完成收敛",
        ),
        DagEdge::new(
            BugLifecycleNode::CommitBugMutation,
            BugLifecycleBranch::Rejected,
            BugLifecycleNode::FinalizeBugLifecycle,
            "台账写入失败汇聚",
        ),
    ],
};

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

// ---------------------------------------------------------------------------
// 2i. Executable DAG Table: Review Receipt Acceptance Gate (`REVIEW_ACCEPTANCE_GATE_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewAcceptanceGateNode {
    EvaluateGateScope,
    VerifySelfReceipt,
    VerifyDirectEngineeringChildren,
    FinalizeReviewGate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewAcceptanceGateBranch {
    Exempt,
    HasSelfReceipt,
    NoSelfReceipt,
    VerifiedOk,
    Rejected,
}

/// @table:dag object=ReviewAcceptanceGate module=review_gate
pub const REVIEW_ACCEPTANCE_GATE_DAG: DagTable<
    ReviewAcceptanceGateNode,
    ReviewAcceptanceGateBranch,
> = DagTable {
    id: "review_acceptance_gate",
    title: "工程任务独立 Reviewer .md 报告与回执验收门禁可执行 SESE DAG",
    entry: ReviewAcceptanceGateNode::EvaluateGateScope,
    exit: ReviewAcceptanceGateNode::FinalizeReviewGate,
    nodes: &[
        DagNodeMeta::new(
            ReviewAcceptanceGateNode::EvaluateGateScope,
            "evaluate_gate_scope",
            "经 REVIEW_GATE_POLICY_TABLE 与 REVIEW_RECEIPT_GATE_SCOPE_TABLE 判定是否需强制验收",
        ),
        DagNodeMeta::new(
            ReviewAcceptanceGateNode::VerifySelfReceipt,
            "verify_self_receipt",
            "校验本任务最新 ReviewReceipt 结论、2 轮熔断上限与独立 .md 报告文件",
        ),
        DagNodeMeta::new(
            ReviewAcceptanceGateNode::VerifyDirectEngineeringChildren,
            "verify_direct_engineering_children",
            "对父级编排任务逐一核验直属工程子任务的最新有效 ReviewReceipt",
        ),
        DagNodeMeta::new(
            ReviewAcceptanceGateNode::FinalizeReviewGate,
            "finalize_review_gate",
            "统一返回已核验 ReviewReceipt、豁免放行或 ERP 门禁拒绝指引（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            ReviewAcceptanceGateNode::EvaluateGateScope,
            ReviewAcceptanceGateBranch::Exempt,
            ReviewAcceptanceGateNode::FinalizeReviewGate,
            "非工程任务或子代理豁免放行",
        ),
        DagEdge::new(
            ReviewAcceptanceGateNode::EvaluateGateScope,
            ReviewAcceptanceGateBranch::HasSelfReceipt,
            ReviewAcceptanceGateNode::VerifySelfReceipt,
            "本任务存在审查回执待验",
        ),
        DagEdge::new(
            ReviewAcceptanceGateNode::EvaluateGateScope,
            ReviewAcceptanceGateBranch::NoSelfReceipt,
            ReviewAcceptanceGateNode::VerifyDirectEngineeringChildren,
            "本任务无自身回执，转向核验直属工程子任务",
        ),
        DagEdge::new(
            ReviewAcceptanceGateNode::VerifySelfReceipt,
            ReviewAcceptanceGateBranch::VerifiedOk,
            ReviewAcceptanceGateNode::FinalizeReviewGate,
            "自身最新回执与独立 .md 报告校验通过",
        ),
        DagEdge::new(
            ReviewAcceptanceGateNode::VerifySelfReceipt,
            ReviewAcceptanceGateBranch::Rejected,
            ReviewAcceptanceGateNode::FinalizeReviewGate,
            "打回待返工、2 轮熔断或缺少有效 .md 报告拒绝汇聚",
        ),
        DagEdge::new(
            ReviewAcceptanceGateNode::VerifyDirectEngineeringChildren,
            ReviewAcceptanceGateBranch::VerifiedOk,
            ReviewAcceptanceGateNode::FinalizeReviewGate,
            "全部直属工程子任务回执校验通过",
        ),
        DagEdge::new(
            ReviewAcceptanceGateNode::VerifyDirectEngineeringChildren,
            ReviewAcceptanceGateBranch::Rejected,
            ReviewAcceptanceGateNode::FinalizeReviewGate,
            "缺失自身及子任务有效审查回执拒绝汇聚",
        ),
    ],
};

// ---------------------------------------------------------------------------
// 2j. Executable DAG Table: Blocked / Ask Escalation Triage (`ESCALATION_TRIAGE_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscalationTriageNode {
    ValidateEscalationTransition,
    ResolveApproverAndChain,
    AppendJournalAndParkActiveTurn,
    DispatchApproverNotification,
    FinalizeEscalation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscalationTriageBranch {
    Next,
    Rejected,
}

/// @table:dag object=EscalationTriageGate module=escalation
pub const ESCALATION_TRIAGE_DAG: DagTable<EscalationTriageNode, EscalationTriageBranch> = DagTable {
    id: "escalation_triage_gate",
    title: "任务受阻与请示分层升级、审批路由与唤醒可执行 SESE DAG",
    entry: EscalationTriageNode::ValidateEscalationTransition,
    exit: EscalationTriageNode::FinalizeEscalation,
    nodes: &[
        DagNodeMeta::new(
            EscalationTriageNode::ValidateEscalationTransition,
            "validate_escalation_transition",
            "校验任务存在性与 TaskFSM AskUser / AskAgent 角色状态合法性",
        ),
        DagNodeMeta::new(
            EscalationTriageNode::ResolveApproverAndChain,
            "resolve_approver_and_chain",
            "经 ESCALATION_APPROVER_DECISION_TABLE 解析升级链、当前裁决者与人类审批标记",
        ),
        DagNodeMeta::new(
            EscalationTriageNode::AppendJournalAndParkActiveTurn,
            "append_journal_and_park_active_turn",
            "落盘 task.waiting / task.blocked、中止占槽推理并重建快照",
        ),
        DagNodeMeta::new(
            EscalationTriageNode::DispatchApproverNotification,
            "dispatch_approver_notification",
            "按需投递显式 Manager 优先收件箱唤醒或广播人类审批事件",
        ),
        DagNodeMeta::new(
            EscalationTriageNode::FinalizeEscalation,
            "finalize_escalation",
            "统一返回升级后任务投影或结构化拒绝（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            EscalationTriageNode::ValidateEscalationTransition,
            EscalationTriageBranch::Next,
            EscalationTriageNode::ResolveApproverAndChain,
            "状态转移校验通过",
        ),
        DagEdge::new(
            EscalationTriageNode::ValidateEscalationTransition,
            EscalationTriageBranch::Rejected,
            EscalationTriageNode::FinalizeEscalation,
            "未知任务或终态不允许请示拒绝汇聚",
        ),
        DagEdge::new(
            EscalationTriageNode::ResolveApproverAndChain,
            EscalationTriageBranch::Next,
            EscalationTriageNode::AppendJournalAndParkActiveTurn,
            "裁决者与升级链已确定",
        ),
        DagEdge::new(
            EscalationTriageNode::AppendJournalAndParkActiveTurn,
            EscalationTriageBranch::Next,
            EscalationTriageNode::DispatchApproverNotification,
            "事件已落盘且活跃槽位已释放",
        ),
        DagEdge::new(
            EscalationTriageNode::AppendJournalAndParkActiveTurn,
            EscalationTriageBranch::Rejected,
            EscalationTriageNode::FinalizeEscalation,
            "日志落盘失败汇聚",
        ),
        DagEdge::new(
            EscalationTriageNode::DispatchApproverNotification,
            EscalationTriageBranch::Next,
            EscalationTriageNode::FinalizeEscalation,
            "通知与唤醒分派完成收敛",
        ),
    ],
};

// ---------------------------------------------------------------------------
// 2k. Executable DAG Table: Live Turn Stream Step (`LIVE_STREAM_STEP_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveStreamStepNode {
    CheckAbortOrAgyBranch,
    PrepareClockAndCompaction,
    InvokeModel,
    HandleModelOutputFsm,
    HandleModelErrorFsm,
    FinalizeStreamStep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveStreamStepBranch {
    PreparationFailed,
    Aborted,
    HandledByAgy,
    HttpStream,
    Next,
    ModelSucceeded,
    ModelFailed,
}

/// @table:dag object=LiveStreamStep module=turn_loop_stream
pub const LIVE_STREAM_STEP_DAG: DagTable<LiveStreamStepNode, LiveStreamStepBranch> = DagTable {
    id: "live_stream_step",
    title: "实时推理单步上下文压缩、流式解码、工具门禁与故障切换可执行 SESE DAG",
    entry: LiveStreamStepNode::CheckAbortOrAgyBranch,
    exit: LiveStreamStepNode::FinalizeStreamStep,
    nodes: &[
        DagNodeMeta::new(
            LiveStreamStepNode::CheckAbortOrAgyBranch,
            "check_abort_or_agy_branch",
            "检查中止信号并按协议路由托管 AGY CLI 分支或 HTTP SSE 主链",
        ),
        DagNodeMeta::new(
            LiveStreamStepNode::PrepareClockAndCompaction,
            "prepare_clock_and_compaction",
            "按需注入 10 分钟时钟锚点并执行在线上下文窗口压缩",
        ),
        DagNodeMeta::new(
            LiveStreamStepNode::InvokeModel,
            "invoke_model",
            "执行单次模型调用并监听抢占",
        ),
        DagNodeMeta::new(
            LiveStreamStepNode::HandleModelOutputFsm,
            "handle_model_output_fsm",
            "记录用量与调试轨迹，执行 TurnFSM 空响应/合同纠偏/工具执行决策",
        ),
        DagNodeMeta::new(
            LiveStreamStepNode::HandleModelErrorFsm,
            "handle_model_error_fsm",
            "执行 TurnErrorFSM 多级健康备用 Provider 故障切换或终态升级",
        ),
        DagNodeMeta::new(
            LiveStreamStepNode::FinalizeStreamStep,
            "finalize_stream_step",
            "统一输出单步 Continue / Break 控制流收敛（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            LiveStreamStepNode::CheckAbortOrAgyBranch,
            LiveStreamStepBranch::Aborted,
            LiveStreamStepNode::FinalizeStreamStep,
            "任务已中止收敛",
        ),
        DagEdge::new(
            LiveStreamStepNode::CheckAbortOrAgyBranch,
            LiveStreamStepBranch::HandledByAgy,
            LiveStreamStepNode::FinalizeStreamStep,
            "托管 AGY 分支单轮处理完成收敛",
        ),
        DagEdge::new(
            LiveStreamStepNode::CheckAbortOrAgyBranch,
            LiveStreamStepBranch::ModelFailed,
            LiveStreamStepNode::HandleModelErrorFsm,
            "AGY 与 HTTP 共用当前请求的重试预算",
        ),
        DagEdge::new(
            LiveStreamStepNode::CheckAbortOrAgyBranch,
            LiveStreamStepBranch::HttpStream,
            LiveStreamStepNode::PrepareClockAndCompaction,
            "进入 HTTP SSE 流式单步",
        ),
        DagEdge::new(
            LiveStreamStepNode::PrepareClockAndCompaction,
            LiveStreamStepBranch::PreparationFailed,
            LiveStreamStepNode::FinalizeStreamStep,
            "上下文准备失败，保留原始错误并收口",
        ),
        DagEdge::new(
            LiveStreamStepNode::PrepareClockAndCompaction,
            LiveStreamStepBranch::Aborted,
            LiveStreamStepNode::FinalizeStreamStep,
            "交接等待期间收到停止请求，保留未完成上下文",
        ),
        DagEdge::new(
            LiveStreamStepNode::PrepareClockAndCompaction,
            LiveStreamStepBranch::Next,
            LiveStreamStepNode::InvokeModel,
            "上下文与时钟锚点就绪",
        ),
        DagEdge::new(
            LiveStreamStepNode::InvokeModel,
            LiveStreamStepBranch::Aborted,
            LiveStreamStepNode::FinalizeStreamStep,
            "流式等待期间收到中止信号收敛",
        ),
        DagEdge::new(
            LiveStreamStepNode::InvokeModel,
            LiveStreamStepBranch::ModelSucceeded,
            LiveStreamStepNode::HandleModelOutputFsm,
            "模型响应成功返回",
        ),
        DagEdge::new(
            LiveStreamStepNode::InvokeModel,
            LiveStreamStepBranch::ModelFailed,
            LiveStreamStepNode::HandleModelErrorFsm,
            "模型调用失败进入错误状态机",
        ),
        DagEdge::new(
            LiveStreamStepNode::HandleModelOutputFsm,
            LiveStreamStepBranch::Next,
            LiveStreamStepNode::FinalizeStreamStep,
            "TurnFSM 输出分支执行完毕收敛",
        ),
        DagEdge::new(
            LiveStreamStepNode::HandleModelErrorFsm,
            LiveStreamStepBranch::Next,
            LiveStreamStepNode::FinalizeStreamStep,
            "TurnErrorFSM 故障切换或终态升级完成收敛",
        ),
    ],
};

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

/// Exports all live executable DAG tables (JSON + Mermaid) directly from the compiled tables.
pub fn export_runtime_dag_tables_json() -> Value {
    json!({
        "ok": true,
        "engine": "dag_table_sese_v1",
        "tables": [
            export_dag_json(&TOOL_EXEC_GATE_DAG),
            export_dag_json(&TASK_CREATE_DISPATCH_DAG),
            export_dag_json(&AGENT_TASK_DISPATCH_DAG),
            export_dag_json(&TASK_WAKEUP_DAG),
            export_dag_json(&TASK_MUTATE_DAG),
            export_dag_json(&TICKET_LIFECYCLE_DAG),
            export_dag_json(&BUG_LIFECYCLE_DAG),
            export_dag_json(&WORKSPACE_CREATE_DAG),
            export_dag_json(&WATCHDOG_ANOMALY_SWEEP_DAG),
            export_dag_json(&REVIEW_ACCEPTANCE_GATE_DAG),
            export_dag_json(&ESCALATION_TRIAGE_DAG),
            export_dag_json(&LIVE_STREAM_STEP_DAG),
            export_dag_json(&MEMORY_APPROVAL_SETTLEMENT_DAG),
            export_dag_json(&QQBOT_INBOUND_DISPATCH_DAG),
        ]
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
        validate_dag_table(&TOOL_EXEC_GATE_DAG).expect("TOOL_EXEC_GATE_DAG must be valid SESE");
        validate_dag_table(&TASK_CREATE_DISPATCH_DAG)
            .expect("TASK_CREATE_DISPATCH_DAG must be valid SESE");
        validate_dag_table(&AGENT_TASK_DISPATCH_DAG)
            .expect("AGENT_TASK_DISPATCH_DAG must be valid SESE");
        validate_dag_table(&TASK_WAKEUP_DAG).expect("TASK_WAKEUP_DAG must be valid SESE");
        validate_dag_table(&TASK_MUTATE_DAG).expect("TASK_MUTATE_DAG must be valid SESE");
        validate_dag_table(&TICKET_LIFECYCLE_DAG)
            .expect("TICKET_LIFECYCLE_DAG must be valid SESE");
        validate_dag_table(&BUG_LIFECYCLE_DAG).expect("BUG_LIFECYCLE_DAG must be valid SESE");
        validate_dag_table(&WORKSPACE_CREATE_DAG)
            .expect("WORKSPACE_CREATE_DAG must be valid SESE");
        validate_dag_table(&WATCHDOG_ANOMALY_SWEEP_DAG)
            .expect("WATCHDOG_ANOMALY_SWEEP_DAG must be valid SESE");
        validate_dag_table(&REVIEW_ACCEPTANCE_GATE_DAG)
            .expect("REVIEW_ACCEPTANCE_GATE_DAG must be valid SESE");
        validate_dag_table(&ESCALATION_TRIAGE_DAG)
            .expect("ESCALATION_TRIAGE_DAG must be valid SESE");
        validate_dag_table(&LIVE_STREAM_STEP_DAG)
            .expect("LIVE_STREAM_STEP_DAG must be valid SESE");
        validate_dag_table(&MEMORY_APPROVAL_SETTLEMENT_DAG)
            .expect("MEMORY_APPROVAL_SETTLEMENT_DAG must be valid SESE");
        validate_dag_table(&QQBOT_INBOUND_DISPATCH_DAG)
            .expect("QQBOT_INBOUND_DISPATCH_DAG must be valid SESE");

        let exported = export_runtime_dag_tables_json();
        assert_eq!(exported["tables"].as_array().map(|a| a.len()), Some(14));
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
