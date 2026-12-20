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
pub struct ToolCategoryPromptLink {
    pub category: PromptToolCategory,
    pub tool_summary: &'static str,
    pub linked_items: &'static [&'static str],
}

/// @table:decisions object=Prompt kind=tool_category module=config
/// Maps each tool category to its representative tools and the prompt items that govern it.
pub const PROMPT_TOOL_CATEGORY_TABLE: &[ToolCategoryPromptLink] = &[
    ToolCategoryPromptLink {
        category: PromptToolCategory::CodeIntelRead,
        tool_summary: "code.search, code.symbols, code.calls, code.value_flow, code.query, read_file",
        linked_items: &["tools_intel_read"],
    },
    ToolCategoryPromptLink {
        category: PromptToolCategory::WorkspaceWrite,
        tool_summary: "write_file, edit_file, exec_command",
        linked_items: &["tools_workspace_write"],
    },
    ToolCategoryPromptLink {
        category: PromptToolCategory::HumanChannel,
        tool_summary: "task.set_title, ask.user, user.present (alias present: items/files -> html_file|html|markdown_file|markdown|image|table|mermaid|file|link), user.reply (alias user.update), qqbot.send, browser.takeover, vault.request_credential",
        linked_items: &["user_relation_explicit_ceo"],
    },
    ToolCategoryPromptLink {
        category: PromptToolCategory::AgentEscalation,
        tool_summary: "ask.agent, swarm.send (comm.send), swarm.list (board.read), swarm.read (task.inspect), permission.request, turn.end",
        linked_items: &["user_relation_isolated", "problem_leaf"],
    },
    ToolCategoryPromptLink {
        category: PromptToolCategory::TicketBoardManage,
        tool_summary: "swarm.list (board.read, scope.status), swarm.read (task.inspect), checkpoint.tree, checkpoint.read, ticket.*, bug.*, task.accept, task.reject, task.close, approval.*, inbox.*",
        linked_items: &["ticket_manage_issuer", "board_triage_issuer"],
    },
    ToolCategoryPromptLink {
        category: PromptToolCategory::SubagentOrchestration,
        tool_summary: "swarm.spawn (task.create), swarm.send (comm.send), swarm.list (board.read), swarm.read (task.inspect), plan.update, task.accept, task.reject, approval.approve, approval.reject",
        linked_items: &["ticket_execute_implicit", "board_monitor_implicit", "problem_implicit"],
    },
    ToolCategoryPromptLink {
        category: PromptToolCategory::PatrolOps,
        tool_summary: "patrol.*",
        linked_items: &["role_patrol"],
    },
    ToolCategoryPromptLink {
        category: PromptToolCategory::MemoryOps,
        tool_summary: "memory.propose_approval",
        linked_items: &["role_memory"],
    },
    ToolCategoryPromptLink {
        category: PromptToolCategory::ReviewAuditOps,
        tool_summary: "review.write_report, swarm.list, swarm.read, turn.end",
        linked_items: &["role_reviewer"],
    },
    ToolCategoryPromptLink {
        category: PromptToolCategory::TechMasterDirect,
        tool_summary: "task.close, ask.user, browser.takeover, session.list, remote.*, browser.*, checkpoint.*, web.*",
        linked_items: &["user_relation_tech_master", "problem_tech_master", "role_tech_master"],
    },
];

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
        summary: "精简系统身份、Project Center 混合看板协作、按需释放 Runtime 与技能路由入口",
    },
    PromptItemDef {
        id: "tools_intel_read",
        block: PromptBlock::Tools,
        rel_path: "prompts/items/tools_intel_read.md",
        summary: "内置只读代码检索优先与 shell 降级边界",
    },
    PromptItemDef {
        id: "tools_workspace_write",
        block: PromptBlock::Tools,
        rel_path: "prompts/items/tools_workspace_write.md",
        summary: "工作区写操作隔离与高危命令红线",
    },
    PromptItemDef {
        id: "ticket_manage_issuer",
        block: PromptBlock::Ticket,
        rel_path: "prompts/items/ticket_manage_issuer.md",
        summary: "显式/CEO 的 Bug-Ticket 建档、派发与验收结案",
    },
    PromptItemDef {
        id: "ticket_execute_implicit",
        block: PromptBlock::Ticket,
        rel_path: "prompts/items/ticket_execute_implicit.md",
        summary: "隐式编排者的 Ticket 承接、执行与交回",
    },
    PromptItemDef {
        id: "board_triage_issuer",
        block: PromptBlock::Board,
        rel_path: "prompts/items/board_triage_issuer.md",
        summary: "显式/CEO 的 Project Center Board 巡检、Priority Inbox 与零轮询单次收口",
    },
    PromptItemDef {
        id: "board_monitor_implicit",
        block: PromptBlock::Board,
        rel_path: "prompts/items/board_monitor_implicit.md",
        summary: "隐式 Leader 的事件唤醒、按 ID 引用看板证据与按需释放 Runtime",
    },
    PromptItemDef {
        id: "problem_explicit_ceo",
        block: PromptBlock::ProblemHandling,
        rel_path: "prompts/items/problem_explicit_ceo.md",
        summary: "显式/CEO 遇障自主裁决、失败重派、禁伪造审批与交接释放 Runtime",
    },
    PromptItemDef {
        id: "problem_implicit",
        block: PromptBlock::ProblemHandling,
        rel_path: "prompts/items/problem_implicit.md",
        summary: "隐式 Leader 遇障重试、10 轮审查熔断接管与零等待释放 Runtime",
    },
    PromptItemDef {
        id: "problem_leaf",
        block: PromptBlock::ProblemHandling,
        rel_path: "prompts/items/problem_leaf.md",
        summary: "叶子角色遇阻停止、如实上报并立即释放 Runtime",
    },
    PromptItemDef {
        id: "user_relation_explicit_ceo",
        block: PromptBlock::UserRelation,
        rel_path: "prompts/items/user_relation_explicit_ceo.md",
        summary: "显式/CEO 与用户关系：直答优先、派前对齐、高危才问、不透传内部标识",
    },
    PromptItemDef {
        id: "user_relation_isolated",
        block: PromptBlock::UserRelation,
        rel_path: "prompts/items/user_relation_isolated.md",
        summary: "非用户面角色与人类严格隔离（禁 ask.user）",
    },
    PromptItemDef {
        id: "user_relation_tech_master",
        block: PromptBlock::UserRelation,
        rel_path: "prompts/items/user_relation_tech_master.md",
        summary: "技术大师直面技术沟通、仅在目标歧义/执行不可信样本前 ask.user、子任务模式回传发起方",
    },
    PromptItemDef {
        id: "problem_tech_master",
        block: PromptBlock::ProblemHandling,
        rel_path: "prompts/items/problem_tech_master.md",
        summary: "技术大师失败即信号、单变量实验、穷尽全部可达技术路线后才报阻塞",
    },
    PromptItemDef {
        id: "role_ceo",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_ceo.md",
        summary: "全局 CEO 跨项目路由、多机与远程治理",
    },
    PromptItemDef {
        id: "role_explicit",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_explicit.md",
        summary: "项目显式 Manager：用户接口、单次交接 Implicit、完整交付与通道回复",
    },
    PromptItemDef {
        id: "role_implicit",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_implicit.md",
        summary: "隐式执行 Leader：增量构图、无冲突自包含派发、同侪直交与版本绑定终审",
    },
    PromptItemDef {
        id: "role_memory",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_memory.md",
        summary: "记忆审计员高价值抽象准入与审批唯一通道",
    },
    PromptItemDef {
        id: "role_patrol",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_patrol.md",
        summary: "增量巡检哨兵、4处固定自更新与软规则升级闭环",
    },
    PromptItemDef {
        id: "role_auditor",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_auditor.md",
        summary: "只读深度审计员四维取证",
    },
    PromptItemDef {
        id: "role_worker",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_worker.md",
        summary: "叶子 Worker：严格机械执行、直交 Reviewer 与打回直修闭环",
    },
    PromptItemDef {
        id: "role_reviewer",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_reviewer.md",
        summary: "独立只读 Reviewer：四维唯一性检查、.md 报告与 10 轮熔断直交闭环",
    },
    PromptItemDef {
        id: "role_tech_master",
        block: PromptBlock::RoleCore,
        rel_path: "prompts/items/role_tech_master.md",
        summary: "技术大师（Crack Anything）：纯技术聚焦、证据优先取证与全栈工具链协同",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptRoleSpec {
    pub role_id: &'static str,
    pub title: &'static str,
    pub compiled_filename: &'static str,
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
        title: "Global Control Center CEO",
        compiled_filename: "ceo.md",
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
            "role_ceo",
        ],
        routed_skills: &["internal-collaboration-ticket", "internal-tools", "multi-machine-ota", "patrol-sentinel-scripts", "web-search", "image-generation", "zterm-file-delivery", "mcp"],
    },
    PromptRoleSpec {
        role_id: "explicit",
        title: "Project Interaction Agent",
        compiled_filename: "explicit.md",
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
            "role_explicit",
        ],
        routed_skills: &["internal-collaboration-ticket", "internal-tools", "multi-machine-ota", "patrol-sentinel-scripts", "web-search", "image-generation", "zterm-file-delivery", "mcp"],
    },
    PromptRoleSpec {
        role_id: "implicit",
        title: "Implicit Execution Leader",
        compiled_filename: "implicit.md",
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::WorkspaceWrite,
            PromptToolCategory::AgentEscalation,
            PromptToolCategory::SubagentOrchestration,
        ],
        item_ids: &[
            "core_identity",
            "tools_intel_read",
            "tools_workspace_write",
            "user_relation_isolated",
            "ticket_execute_implicit",
            "board_monitor_implicit",
            "problem_implicit",
            "role_implicit",
        ],
        routed_skills: &["internal-collaboration-ticket", "internal-tools", "multi-machine-ota", "web-search", "image-generation", "zterm-file-delivery", "mcp"],
    },
    PromptRoleSpec {
        role_id: "memory",
        title: "Memory Auditor",
        compiled_filename: "memory.md",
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
        title: "Patrol Sentinel",
        compiled_filename: "patrol.md",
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
        routed_skills: &["patrol-sentinel-scripts", "internal-tools", "multi-machine-ota", "web-search", "mcp"],
    },
    PromptRoleSpec {
        role_id: "auditor",
        title: "Deep Audit Agent",
        compiled_filename: "auditor.md",
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::AgentEscalation,
        ],
        item_ids: &[
            "core_identity",
            "tools_intel_read",
            "user_relation_isolated",
            "problem_leaf",
            "role_auditor",
        ],
        routed_skills: &["internal-tools", "mcp"],
    },
    PromptRoleSpec {
        role_id: "worker",
        title: "Leaf Execution Worker",
        compiled_filename: "worker.md",
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::WorkspaceWrite,
            PromptToolCategory::AgentEscalation,
        ],
        item_ids: &[
            "core_identity",
            "tools_intel_read",
            "user_relation_isolated",
            "tools_workspace_write",
            "problem_leaf",
            "role_worker",
        ],
        routed_skills: &["internal-tools", "multi-machine-ota", "web-search", "image-generation", "zterm-file-delivery", "mcp"],
    },
    PromptRoleSpec {
        role_id: "reviewer",
        title: "Independent Read-Only Reviewer",
        compiled_filename: "reviewer.md",
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::AgentEscalation,
            PromptToolCategory::ReviewAuditOps,
        ],
        item_ids: &[
            "core_identity",
            "tools_intel_read",
            "user_relation_isolated",
            "problem_leaf",
            "role_reviewer",
        ],
        routed_skills: &["internal-collaboration-ticket", "internal-tools", "mcp"],
    },
    PromptRoleSpec {
        role_id: "tech_master",
        title: "Technical Master (Crack Anything)",
        compiled_filename: "tech_master.md",
        tool_categories: &[
            PromptToolCategory::CodeIntelRead,
            PromptToolCategory::WorkspaceWrite,
            PromptToolCategory::TechMasterDirect,
            PromptToolCategory::AgentEscalation,
        ],
        item_ids: &[
            "core_identity",
            "tools_intel_read",
            "tools_workspace_write",
            "user_relation_tech_master",
            "problem_tech_master",
            "role_tech_master",
        ],
        routed_skills: &[
            "tech-master-workbench",
            "hot-override-evolution",
            "reverse-engineer-anything",
            "craft-anything",
            "reverse-workbench",
            "apk-reverse",
            "ghidra-cli",
            "binary-reverse-engineering",
            "internal-tools",
            "multi-machine-ota",
            "web-search",
            "zterm-file-delivery",
        ],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillRoleVariantRule {
    pub id: &'static str,
    pub skill_name: &'static str,
    pub role_id: &'static str,
    pub rel_path: &'static str,
}

/// @table:decisions object=Skill kind=role_variant_routing module=config
/// Declares role-specific skill document routing (falling back to `"default"` `SKILL.md` when no
/// role override is registered).
pub const SKILL_ROLE_VARIANT_TABLE: &[SkillRoleVariantRule] = &[];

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
