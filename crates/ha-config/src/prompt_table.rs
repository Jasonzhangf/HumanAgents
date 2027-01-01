//! Declarative Tool-Category, Prompt-Item, Role-Composition & Skill-Variant Tables.
//!
//! Single source of truth shared between `build.rs` (compile-time `.md` compilation) and
//! `ha-config` runtime queries.

use appsdk_table_engine::find_rule as try_select;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptBlock {
    Core,
    Tools,
    Ticket,
    Board,
    ProblemHandling,
    UserRelation,
    RoleCore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptToolCategory {
    CodeIntelRead,
    WorkspaceWrite,
    HumanChannel,
    AgentEscalation,
    TicketBoardManage,
    SubagentOrchestration,
    PatrolOps,
    MemoryOps,
    ReviewAuditOps,
    TechMasterDirect,
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptItemDef {
    pub id: &'static str,
    pub block: PromptBlock,
    pub rel_path: &'static str,
    pub summary: &'static str,
}

/// @table:decisions object=Prompt kind=feature_items module=config
/// Atomic functional prompt items compiled per role; detailed procedures live in skills.
pub const PROMPT_ITEM_TABLE: &[PromptItemDef] = &[
    PromptItemDef {
        id: "core_identity",
        block: PromptBlock::Core,
        rel_path: "prompts/items/core_identity.md",
        summary: "Durable Runtime 身份、技术与事实本位（只关心事实，零政治或主观偏见）、Core-First 反过度防御纪律与 Run-to-Yield 循环",
    },
    PromptItemDef {
        id: "engineering_discipline",
        block: PromptBlock::Core,
        rel_path: "prompts/items/engineering_discipline.md",
        summary: "条件严格工程纪律（算子优先、纯策略零控制流、SESE/状态表分离、减法重构与死代码消融）",
    },
    PromptItemDef {
        id: "tools_intel_read",
        block: PromptBlock::Tools,
        rel_path: "prompts/items/tools_intel_read.md",
        summary: "内置结构化代码检索算子优先与 shell 降级边界",
    },
    PromptItemDef {
        id: "tools_workspace_write",
        block: PromptBlock::Tools,
        rel_path: "prompts/items/tools_workspace_write.md",
        summary: "工作区写作用域隔离、外部副作用幂等（Reconcile-Before-Act）、Sync-to-Async 后台作业卸载与宿主机安全红线",
    },
    PromptItemDef {
        id: "ticket_manage_issuer",
        block: PromptBlock::Ticket,
        rel_path: "prompts/items/ticket_manage_issuer.md",
        summary: "前台协调器/全局监督器的域内 Task 委托、跨项目 SLA Ticket 契约与多编排器突发扇出策略",
    },
    PromptItemDef {
        id: "ticket_execute_implicit",
        block: PromptBlock::Ticket,
        rel_path: "prompts/items/ticket_execute_implicit.md",
        summary: "后台 DAG 编排器的委托任务与跨项目 SLA Ticket 承接、执行与版本绑定交回",
    },
    PromptItemDef {
        id: "board_triage_issuer",
        block: PromptBlock::Board,
        rel_path: "prompts/items/board_triage_issuer.md",
        summary: "前台协调器/全局监督器的单遍唤醒分诊、幂等 Actor Mailbox 自动领单与零空转收口",
    },
    PromptItemDef {
        id: "board_monitor_implicit",
        block: PromptBlock::Board,
        rel_path: "prompts/items/board_monitor_implicit.md",
        summary: "后台 DAG 编排器的事件驱动唤醒消费、动态 DAG 扇出与 Run-to-Yield 让出",
    },
    PromptItemDef {
        id: "problem_explicit_ceo",
        block: PromptBlock::ProblemHandling,
        rel_path: "prompts/items/problem_explicit_ceo.md",
        summary: "任务第一责任人铁律、遇阻多路径穷尽、禁甩锅停机、有界重试毒丸隔离与版本绑定交付裁决",
    },
    PromptItemDef {
        id: "problem_implicit",
        block: PromptBlock::ProblemHandling,
        rel_path: "prompts/items/problem_implicit.md",
        summary: "执行域总负责人遇阻必破、穷尽自治路径后方可上抛、原地重试与毒丸隔离替换推进",
    },
    PromptItemDef {
        id: "problem_leaf",
        block: PromptBlock::ProblemHandling,
        rel_path: "prompts/items/problem_leaf.md",
        summary: "作用域叶子角色快速失败上报、禁越级与立即让出执行槽位",
    },
    PromptItemDef {
        id: "user_relation_explicit_ceo",
        block: PromptBlock::UserRelation,
        rel_path: "prompts/items/user_relation_explicit_ceo.md",
        summary: "人机交互交付、结构化 HITL 中断（ask.user）、结束总结契约与四路退出状态机",
    },
    PromptItemDef {
        id: "user_relation_isolated",
        block: PromptBlock::UserRelation,
        rel_path: "prompts/items/user_relation_isolated.md",
        summary: "后台内部角色与人类通道严格物理隔离（Invalid Action Masking）",
    },
    PromptItemDef {
        id: "user_relation_tech_master",
        block: PromptBlock::UserRelation,
        rel_path: "prompts/items/user_relation_tech_master.md",
        summary: "TechMaster 专属：人类掌管价值与授权判断、Agent 纯技术事实交付与高危样本 HITL 授权门",
    },
    PromptItemDef {
        id: "problem_tech_master",
        block: PromptBlock::ProblemHandling,
        rel_path: "prompts/items/problem_tech_master.md",
        summary: "TechMaster 专属：逆向/网络协议/漏洞扫描中性手术刀诊断、单变量实验与多路线穷尽",
    },
    PromptItemDef {
        id: "dispatch_dag",
        block: PromptBlock::ProblemHandling,
        rel_path: "prompts/items/dispatch_dag.md",
        summary: "Efficiency-First Dispatch：只读多轨鼓励扇出、无意义拆分单线最快、派发前画 DAG 执行图并最大化节点独立性",
    },
    PromptItemDef {
        id: "role_ceo",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_ceo.md",
        summary: "Top-Level Governance Supervisor：跨项目 SLA 路由、用户主动发起请求的聚合与多机租约治理",
    },
    PromptItemDef {
        id: "role_explicit",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_explicit.md",
        summary: "Front-Stage Interaction Coordinator：单并发人机入口、微改直办与单一后台编排器委托",
    },
    PromptItemDef {
        id: "role_implicit",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_implicit.md",
        summary: "Back-Stage DAG Orchestrator：效率优先分流与最小依赖宽 DAG 编排（Wave 0 并发最大化、共享 Worktree 零冲突协同、版本绑定核验）",
    },
    PromptItemDef {
        id: "role_memory",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_memory.md",
        summary: "Offline Episodic-to-Semantic Memory Consolidator：CoALA 四层记忆隔离、串行单例巩固与本体漂移归因",
    },
    PromptItemDef {
        id: "role_patrol",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_patrol.md",
        summary: "Dual-Track Reconciliation Sentinel：Level-Triggered Reconciliation 零 Token 探针与增量状态对账闭环",
    },
    PromptItemDef {
        id: "role_auditor",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_auditor.md",
        summary: "Independent Read-Only Deep Audit Agent：PDP/PEP 单一真源与四维只读取证",
    },
    PromptItemDef {
        id: "role_worker",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_worker.md",
        summary: "Scoped Leaf Execution Worker：writeScope 隔离执行、桌面 CUA 调用与单轨回传编排器",
    },
    PromptItemDef {
        id: "role_reviewer",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_reviewer.md",
        summary: "Independent Read-Only Verification Reviewer：Diff 聚焦核验与版本绑定 ReviewReceipt 签发",
    },
    PromptItemDef {
        id: "role_tech_master",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_tech_master.md",
        summary: "TechMaster 专属：授权防御性安全研究（逆向/网络分析/漏洞扫描零误拒）、分级取证与热覆盖自进化",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptRoleSpec {
    pub role_id: &'static str,
    pub title: &'static str,
    pub compiled_filename: &'static str,
    pub max_compiled_bytes: usize,
    pub tool_categories: &'static [PromptToolCategory],
    pub item_ids: &'static [&'static str],
    pub routed_skills: &'static [&'static str],
}

/// @table:decisions object=Prompt kind=role_composition module=config
/// Declares the exact ordered functional prompt items, tool categories, and skill routes
/// compiled into each role's single `.md` system prompt.
pub const PROMPT_ROLE_COMPOSITION_TABLE: &[PromptRoleSpec] = &[
    PromptRoleSpec {
        role_id: "ceo",
        title: "Top-Level Governance Supervisor (CEO)",
        compiled_filename: "ceo.md",
        max_compiled_bytes: 19_000,
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::HumanChannel,
            PromptToolCategory::AgentEscalation,
            PromptToolCategory::TicketBoardManage,
            PromptToolCategory::PatrolOps,
        ],
        item_ids: &[
            "core_identity",
            "tools_intel_read",
            "user_relation_explicit_ceo",
            "ticket_manage_issuer",
            "board_triage_issuer",
            "problem_explicit_ceo",
            "dispatch_dag",
            "role_ceo",
        ],
        routed_skills: &["in-your-own-words", "grill-me", "internal-collaboration-ticket", "internal-tools", "web-search", "image-generation", "zterm-file-delivery", "multi-machine-ota", "proactive-progress-drive"],
    },
    PromptRoleSpec {
        role_id: "explicit",
        title: "Front-Stage Interaction Coordinator",
        compiled_filename: "explicit.md",
        max_compiled_bytes: 20_000,
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::WorkspaceWrite,
            PromptToolCategory::HumanChannel,
            PromptToolCategory::AgentEscalation,
            PromptToolCategory::TicketBoardManage,
            PromptToolCategory::PatrolOps,
        ],
        item_ids: &[
            "core_identity",
            "tools_intel_read",
            "tools_workspace_write",
            "user_relation_explicit_ceo",
            "ticket_manage_issuer",
            "board_triage_issuer",
            "problem_explicit_ceo",
            "dispatch_dag",
            "role_explicit",
        ],
        routed_skills: &["in-your-own-words", "grill-me", "internal-collaboration-ticket", "internal-tools", "web-search", "image-generation", "zterm-file-delivery", "nn-code", "nn-browser", "proactive-progress-drive"],
    },
    PromptRoleSpec {
        role_id: "implicit",
        title: "Back-Stage DAG Orchestrator",
        compiled_filename: "implicit.md",
        max_compiled_bytes: 16_000,
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::WorkspaceWrite,
            PromptToolCategory::AgentEscalation,
            PromptToolCategory::SubagentOrchestration,
        ],
        item_ids: &[
            "core_identity",
            "engineering_discipline",
            "tools_intel_read",
            "tools_workspace_write",
            "user_relation_isolated",
            "ticket_execute_implicit",
            "board_monitor_implicit",
            "problem_implicit",
            "dispatch_dag",
            "role_implicit",
        ],
        routed_skills: &["internal-collaboration-ticket", "internal-tools", "fsm-operator-architecture", "operator-driven-coding", "table-first-debugging", "proactive-progress-drive", "web-search", "nn-code", "nn-browser"],
    },
    PromptRoleSpec {
        role_id: "memory",
        title: "Offline Episodic-to-Semantic Memory Consolidator",
        compiled_filename: "memory.md",
        max_compiled_bytes: 5_200,
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::AgentEscalation,
            PromptToolCategory::MemoryOps,
        ],
        item_ids: &[
            "core_identity",
            "tools_intel_read",
            "user_relation_isolated",
            "problem_leaf",
            "role_memory",
        ],
        routed_skills: &["memory-curation", "internal-tools"],
    },
    PromptRoleSpec {
        role_id: "patrol",
        title: "Dual-Track Reconciliation Sentinel",
        compiled_filename: "patrol.md",
        max_compiled_bytes: 6_600,
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::WorkspaceWrite,
            PromptToolCategory::AgentEscalation,
            PromptToolCategory::PatrolOps,
        ],
        item_ids: &[
            "core_identity",
            "tools_intel_read",
            "user_relation_isolated",
            "tools_workspace_write",
            "problem_leaf",
            "role_patrol",
        ],
        routed_skills: &["patrol-sentinel-scripts", "internal-tools", "web-search", "mcp", "nn-code", "nn-browser"],
    },
    PromptRoleSpec {
        role_id: "auditor",
        title: "Independent Read-Only Deep Audit Agent",
        compiled_filename: "auditor.md",
        max_compiled_bytes: 5_400,
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::AgentEscalation,
        ],
        item_ids: &[
            "core_identity",
            "engineering_discipline",
            "tools_intel_read",
            "user_relation_isolated",
            "problem_leaf",
            "role_auditor",
        ],
        routed_skills: &["internal-tools", "operator-driven-coding", "table-first-debugging", "mcp", "nn-code", "nn-browser"],
    },
    PromptRoleSpec {
        role_id: "worker",
        title: "Scoped Leaf Execution Worker",
        compiled_filename: "worker.md",
        max_compiled_bytes: 7_900,
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::WorkspaceWrite,
            PromptToolCategory::AgentEscalation,
        ],
        item_ids: &[
            "core_identity",
            "engineering_discipline",
            "tools_intel_read",
            "user_relation_isolated",
            "tools_workspace_write",
            "problem_leaf",
            "role_worker",
        ],
        routed_skills: &["internal-tools", "fsm-operator-architecture", "operator-driven-coding", "table-first-debugging", "web-search", "mcp", "cua", "nn-code", "nn-browser"],
    },
    PromptRoleSpec {
        role_id: "reviewer",
        title: "Independent Read-Only Verification Reviewer",
        compiled_filename: "reviewer.md",
        max_compiled_bytes: 7_700,
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::AgentEscalation,
            PromptToolCategory::ReviewAuditOps,
        ],
        item_ids: &[
            "core_identity",
            "engineering_discipline",
            "tools_intel_read",
            "user_relation_isolated",
            "problem_leaf",
            "role_reviewer",
        ],
        routed_skills: &["internal-collaboration-ticket", "internal-tools", "fsm-operator-architecture", "operator-driven-coding", "table-first-debugging", "mcp", "nn-code", "nn-browser"],
    },
    PromptRoleSpec {
        role_id: "tech_master",
        title: "Autonomous Specialist Mode (TechMaster)",
        compiled_filename: "tech_master.md",
        max_compiled_bytes: 15_400,
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::WorkspaceWrite,
            PromptToolCategory::TechMasterDirect,
            PromptToolCategory::AgentEscalation,
        ],
        item_ids: &[
            "core_identity",
            "engineering_discipline",
            "tools_intel_read",
            "tools_workspace_write",
            "user_relation_tech_master",
            "problem_tech_master",
            "dispatch_dag",
            "role_tech_master",
        ],
        routed_skills: &[
            "tech-master-workbench",
            "hot-override-evolution",
            "fsm-operator-architecture",
            "operator-driven-coding",
            "table-first-debugging",
            "proactive-progress-drive",
            "reverse-engineer-anything",
            "craft-anything",
            "reverse-workbench",
            "apk-reverse",
            "ghidra-cli",
            "binary-reverse-engineering",
            "internal-tools",
            "web-search",
            "multi-machine-ota",
            "mcp",
            "cua",
            "nn-code",
            "nn-browser",
        ],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StandalonePromptSpec {
    pub id: &'static str,
    pub rel_path: &'static str,
    pub max_bytes: usize,
}

/// @table:decisions object=Prompt kind=standalone_budgets module=config
/// Declares compile-time byte budgets for standalone task prompts outside role composition.
pub const STANDALONE_PROMPT_TABLE: &[StandalonePromptSpec] = &[
    StandalonePromptSpec {
        id: "boot_graph_check",
        rel_path: "prompts/boot_graph_check.md",
        max_bytes: 1_300,
    },
    StandalonePromptSpec {
        id: "dead_upstream_audit",
        rel_path: "prompts/dead_upstream_audit.md",
        max_bytes: 1_700,
    },
    StandalonePromptSpec {
        id: "dead_upstream_cleanup",
        rel_path: "prompts/dead_upstream_cleanup.md",
        max_bytes: 850,
    },
    StandalonePromptSpec {
        id: "tech_master_periodic_retrospective",
        rel_path: "prompts/tech_master_periodic_retrospective.md",
        max_bytes: 1_900,
    },
    StandalonePromptSpec {
        id: "project_auto_audit",
        rel_path: "prompts/project_auto_audit.md",
        max_bytes: 900,
    },
    StandalonePromptSpec {
        id: "bug_review",
        rel_path: "prompts/bug_review.md",
        max_bytes: 1_300,
    },
    StandalonePromptSpec {
        id: "project_code_review",
        rel_path: "prompts/project_code_review.md",
        max_bytes: 1_450,
    },
    StandalonePromptSpec {
        id: "standalone_task_audit",
        rel_path: "prompts/standalone_task_audit.md",
        max_bytes: 1_600,
    },
    StandalonePromptSpec {
        id: "ticket_audit",
        rel_path: "prompts/ticket_audit.md",
        max_bytes: 700,
    },
    StandalonePromptSpec {
        id: "audit_rework",
        rel_path: "prompts/audit_rework.md",
        max_bytes: 800,
    },
    StandalonePromptSpec {
        id: "android_local_workspace",
        rel_path: "prompts/android_local_workspace.md",
        max_bytes: 2_800,
    },
    StandalonePromptSpec {
        id: "base_charter",
        rel_path: "prompts/base_charter.md",
        max_bytes: 2_400,
    },
];

/// Pure table lookup returning the role-scoped `routed_skills` list declared in
/// `PROMPT_ROLE_COMPOSITION_TABLE`.
pub fn routed_skills_for_role(role_id: &str) -> Option<&'static [&'static str]> {
    select_prompt_role(PROMPT_ROLE_COMPOSITION_TABLE, role_id)
        .expect("PROMPT_ROLE_COMPOSITION_TABLE must not contain ambiguous role keys")
        .map(|r| r.routed_skills)
}

fn select_prompt_role<'a>(
    rows: &'a [PromptRoleSpec],
    role_id: &str,
) -> Result<Option<&'a PromptRoleSpec>, &'static str> {
    try_select(rows, |r| r.role_id == role_id)
}

#[cfg(test)]
mod routecodex_selection_tests {
    use super::*;

    #[test]
    fn ambiguous_prompt_role_match_is_rejected() {
        let role = PROMPT_ROLE_COMPOSITION_TABLE[0];
        let duplicate_roles = [role, role];

        assert!(matches!(
            select_prompt_role(&duplicate_roles, role.role_id),
            Err("TABLE_RULE_AMBIGUOUS")
        ));
        assert!(matches!(
            select_prompt_role(&[role], "__missing_role__"),
            Ok(None)
        ));
    }
}
