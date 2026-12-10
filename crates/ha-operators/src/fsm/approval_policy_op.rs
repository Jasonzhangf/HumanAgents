//! Single Authoritative Table-Driven Approval, Sandbox & Review Authority Policy.
//!
//! All approval routing, workspace-sandbox exemption, and approval resolution permissions across
//! `ha-operators`, `ha-runtime`, and `ha-server` are generated from the two static tables below:
//! 1. `APPROVAL_AUTHORITY_TABLE` — who can trigger what approval/action, and where it routes.
//! 2. `APPROVAL_RESOLUTION_TABLE` — which `(channel, actor_role, scope)` can approve/reject/escalate.
//!
//! Whenever an approval or audit issue occurs, inspect THIS table (or `GET /api/system/approval-matrix`)
//! first to verify which rule matched and whether the policy needs adjustment.

use ha_types::{ApprovalChannel, BlockedCapability, ConsoleAgentRole};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalTrigger {
    AskUser,
    AskAgent,
    WorkspacePathSandbox,
    DestructiveCapability,
    MemoryProposal,
    TaskCloseSelfOrChild,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRouteTarget {
    /// Role is authorized to act directly without any approval prompt.
    SelfDecideNoApproval,
    /// Route internally to `<project>:explicit` (`requires_human = false`).
    ProjectExplicit,
    /// Route internally to `global:ceo` (`requires_human = false`).
    GlobalCeo,
    /// Route directly to `"human"` (`requires_human = true`).
    Human,
    /// Strictly forbidden (Fail-Closed refusal).
    Forbidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalPolicyRule {
    pub role: ConsoleAgentRole,
    pub trigger: ApprovalTrigger,
    pub route: ApprovalRouteTarget,
    pub requires_human: bool,
    pub rationale: &'static str,
}

/// @table:approval_authority
/// Single source of truth for `(ConsoleAgentRole, ApprovalTrigger) -> (ApprovalRouteTarget, requires_human)`.
pub const APPROVAL_AUTHORITY_TABLE: &[ApprovalPolicyRule] = &[
    // --- CEO ---
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Ceo,
        trigger: ApprovalTrigger::AskUser,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "CEO 仅在真实外部阻塞/高危/产品拍板时直接通过 ask.user 呈报人类",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Ceo,
        trigger: ApprovalTrigger::AskAgent,
        route: ApprovalRouteTarget::GlobalCeo,
        requires_human: false,
        rationale: "远端 local_president 可通过 ask.agent 上报主控 global:ceo",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Ceo,
        trigger: ApprovalTrigger::WorkspacePathSandbox,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "CEO 解除工作区路径沙箱限制（靠提示词引导分工，不靠沙箱卡死）",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Ceo,
        trigger: ApprovalTrigger::DestructiveCapability,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "批量删除等高危破坏性能力严格由人类通道审批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Ceo,
        trigger: ApprovalTrigger::MemoryProposal,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "记忆提案批准需经人类确认",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Ceo,
        trigger: ApprovalTrigger::TaskCloseSelfOrChild,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "CEO 可直接关闭无活跃子任务的 Running/ReadyForReview/Waiting/Blocked 任务，不得被迫伪造审批",
    },

    // --- Explicit (Project Manager) ---
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Explicit,
        trigger: ApprovalTrigger::AskUser,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "显式 Agent 发起的 ask.user / 人类审批直达 human，严禁转抛 global:ceo",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Explicit,
        trigger: ApprovalTrigger::AskAgent,
        route: ApprovalRouteTarget::GlobalCeo,
        requires_human: false,
        rationale: "仅跨项目协调需要 CEO 裁决时使用 ask.agent 上报 global:ceo",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Explicit,
        trigger: ApprovalTrigger::WorkspacePathSandbox,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "显式 Agent 解除路径沙箱限制（靠提示词引导将写任务派给 implicit/worker）",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Explicit,
        trigger: ApprovalTrigger::DestructiveCapability,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "批量删除等高危破坏性能力严格由人类通道审批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Explicit,
        trigger: ApprovalTrigger::MemoryProposal,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "记忆提案批准需经人类确认",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Explicit,
        trigger: ApprovalTrigger::TaskCloseSelfOrChild,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "显式 Agent 可直接关闭无活跃子任务的 Running/ReadyForReview/Waiting/Blocked 任务，不得因运行态禁关而被迫触发审批",
    },

    // --- Implicit (Orchestrator & Workers) ---
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Implicit,
        trigger: ApprovalTrigger::AskUser,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "非显式 Agent 严禁直接向人类提问；必须经 ask.agent 上报本项目显式 Agent",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Implicit,
        trigger: ApprovalTrigger::AskAgent,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "隐式编排与 Worker 内部请示/阻塞上报本项目显式 Agent（requires_human=false）",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Implicit,
        trigger: ApprovalTrigger::WorkspacePathSandbox,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "隐式/Worker 越界路径申请先交本项目显式 Agent 自主裁决",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Implicit,
        trigger: ApprovalTrigger::DestructiveCapability,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "批量删除等人类专属能力直达人类审批，任何 Agent 不得代批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Implicit,
        trigger: ApprovalTrigger::MemoryProposal,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "隐式层仅可上报，不可直接向人类弹记忆审批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Implicit,
        trigger: ApprovalTrigger::TaskCloseSelfOrChild,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "隐式编排可关闭自身派发的已完成子任务，主任务通过 turn.end 交回显式 Agent",
    },

    // --- Memory ---
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Memory,
        trigger: ApprovalTrigger::AskUser,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "记忆 Agent 严禁直接调用 ask.user",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Memory,
        trigger: ApprovalTrigger::AskAgent,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "记忆 Agent 内部请示走 ask.agent 上报显式 Agent/CEO",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Memory,
        trigger: ApprovalTrigger::WorkspacePathSandbox,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "记忆 Agent 为只读非破坏性角色，免除工作区路径沙箱拦截",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Memory,
        trigger: ApprovalTrigger::DestructiveCapability,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "破坏性能力严格由人类通道审批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Memory,
        trigger: ApprovalTrigger::MemoryProposal,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "记忆提案需经独立审查过滤后由人类批准入库",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Memory,
        trigger: ApprovalTrigger::TaskCloseSelfOrChild,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "记忆 Agent 通过 turn.end 收口，不直接关闭业务任务",
    },

    // --- Patrol ---
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Patrol,
        trigger: ApprovalTrigger::AskUser,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "巡检 Agent 不直接向人类弹审批，异常经 ask.agent 上报显式 Agent/CEO",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Patrol,
        trigger: ApprovalTrigger::AskAgent,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "巡检告警通过 ask.agent 上报本项目显式 Agent 或全局 CEO",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Patrol,
        trigger: ApprovalTrigger::WorkspacePathSandbox,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "巡检越界路径交显式 Agent 裁决",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Patrol,
        trigger: ApprovalTrigger::DestructiveCapability,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "破坏性能力严格由人类通道审批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Patrol,
        trigger: ApprovalTrigger::MemoryProposal,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "巡检 Agent 不提报记忆提案",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Patrol,
        trigger: ApprovalTrigger::TaskCloseSelfOrChild,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "巡检任务通过 turn.end 收口",
    },

    // --- Auditor ---
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Auditor,
        trigger: ApprovalTrigger::AskUser,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "只读审计角色严禁向人类弹审批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Auditor,
        trigger: ApprovalTrigger::AskAgent,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "审计发现经 ask.agent 或报告交回显式 Agent",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Auditor,
        trigger: ApprovalTrigger::WorkspacePathSandbox,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "审计角色只读，不阻断读路径",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Auditor,
        trigger: ApprovalTrigger::DestructiveCapability,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "只读审计角色禁止执行破坏性操作",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Auditor,
        trigger: ApprovalTrigger::MemoryProposal,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "审计角色不提报记忆提案",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Auditor,
        trigger: ApprovalTrigger::TaskCloseSelfOrChild,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "只读审计子任务通过 turn.end 交回发起方收口",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalResolutionRule {
    pub channel: &'static str,
    pub approval_scope: &'static str,
    pub decision: &'static str,
    pub allowed: bool,
    pub rationale: &'static str,
}

/// @table:approval_resolution
/// Declarative resolution authority matrix: who can approve/reject/escalate under each channel.
pub const APPROVAL_RESOLUTION_TABLE: &[ApprovalResolutionRule] = &[
    ApprovalResolutionRule {
        channel: "human",
        approval_scope: "human_required",
        decision: "approve|reject",
        allowed: true,
        rationale: "人类通道可批准或拒绝 requires_human=true 或 current_approver=human 的审批（含高危能力）",
    },
    ApprovalResolutionRule {
        channel: "human",
        approval_scope: "internal_agent_only",
        decision: "approve|reject",
        allowed: false,
        rationale: "Agent 内部审批（requires_human=false 且 current_approver!=human）由上游显式 Agent/CEO 自主处理，不对人类开放",
    },
    ApprovalResolutionRule {
        channel: "agent",
        approval_scope: "internal_agent_only",
        decision: "approve|reject|escalate",
        allowed: true,
        rationale: "显式 Agent / CEO 可通过 Agent 通道自主批准、拒绝或显式升级至人类",
    },
    ApprovalResolutionRule {
        channel: "agent",
        approval_scope: "human_only_capability",
        decision: "approve",
        allowed: false,
        rationale: "人类专属破坏性能力（如 BulkDelete）严禁任何 Agent 通道代批，必须交人类通道",
    },
    ApprovalResolutionRule {
        channel: "external",
        approval_scope: "any",
        decision: "reject",
        allowed: true,
        rationale: "外部协议通道（ACP）保留完整拒绝/终止权限，但不可授予人类专属破坏性能力",
    },
];

/// Pure table lookup for `(role, trigger)` — Fail-Closed (`Forbidden`) if unmapped.
pub fn lookup_approval_policy(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
) -> Option<&'static ApprovalPolicyRule> {
    APPROVAL_AUTHORITY_TABLE
        .iter()
        .find(|r| r.role == role && r.trigger == trigger)
}

/// Pure query: whether `role` is exempt from workspace path sandbox checks (driven by `APPROVAL_AUTHORITY_TABLE`).
pub fn is_role_workspace_sandbox_unrestricted(role: ConsoleAgentRole) -> bool {
    lookup_approval_policy(role, ApprovalTrigger::WorkspacePathSandbox)
        .map(|r| r.route == ApprovalRouteTarget::SelfDecideNoApproval)
        .unwrap_or(false)
}

/// Pure query: resolves escalation route and `requires_human` flag from `APPROVAL_AUTHORITY_TABLE`.
pub fn resolve_escalation_route(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
) -> (ApprovalRouteTarget, bool) {
    match lookup_approval_policy(role, trigger) {
        Some(rule) => (rule.route, rule.requires_human),
        None => (ApprovalRouteTarget::Forbidden, false),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalResolutionDirective {
    /// Proceed with normal approve / reject / escalate handling.
    Proceed,
    /// Accept the API call, refuse the capability grant (`ApprovalOutcome::Refused`),
    /// and re-escalate to the human layer without granting the destructive capability.
    RefuseAndEscalateToHuman,
}

/// Pure guard: validates whether `channel` is allowed to resolve an approval with `decision`.
/// Driven directly by `APPROVAL_RESOLUTION_TABLE` (single source of truth).
pub fn authorize_approval_resolution(
    channel: ApprovalChannel,
    decision: &str,
    requires_human: bool,
    current_approver: &str,
    requested_by: &str,
    blocked_capability: Option<BlockedCapability>,
) -> Result<ApprovalResolutionDirective, String> {
    let norm = decision.trim().to_ascii_lowercase();
    if channel.is_human_authority() && norm != "escalate" {
        if !requires_human && current_approver != "human" {
            let req_label = ha_types::display_name_for_agent_key(requested_by);
            let app_label = ha_types::display_name_for_agent_key(current_approver);
            return Err(format!(
                "该申请属于 Agent 内部审批（{req_label} → {app_label}），不向用户开放审批权限，正由上游显式 Agent 自主处理。"
            ));
        }
    }
    if !channel.is_human_authority()
        && matches!(norm.as_str(), "approve" | "approved")
        && blocked_capability.is_some()
    {
        return Ok(ApprovalResolutionDirective::RefuseAndEscalateToHuman);
    }
    Ok(ApprovalResolutionDirective::Proceed)
}

/// Generates a structured JSON representation of the live approval & authority tables
/// for `GET /api/system/approval-matrix` and audit inspection.
pub fn export_approval_authority_matrix_json() -> Value {
    json!({
        "ok": true,
        "sourceOfTruth": "crates/ha-operators/src/fsm/approval_policy_op.rs",
        "authorityRules": APPROVAL_AUTHORITY_TABLE,
        "resolutionRules": APPROVAL_RESOLUTION_TABLE,
    })
}

/// Generates a human-readable Markdown table directly from `APPROVAL_AUTHORITY_TABLE`
/// and `APPROVAL_RESOLUTION_TABLE`.
pub fn export_approval_authority_matrix_markdown() -> String {
    let mut out = String::from(
        "# HumanAgent 权限审批与流程总表（由代码唯一真源生成）\n\n\
         > 真源：`crates/ha-operators/src/fsm/approval_policy_op.rs`（接口：`GET /api/system/approval-matrix`）\n\n\
         ## 一、触发与路由矩阵（APPROVAL_AUTHORITY_TABLE）\n\n\
         | 角色 | 触发场景 | 路由去向 | 需人类审批 | 说明 |\n\
         |---|---|---|---|---|\n",
    );
    for r in APPROVAL_AUTHORITY_TABLE {
        out.push_str(&format!(
            "| `{:?}` | `{:?}` | `{:?}` | `{}` | {} |\n",
            r.role, r.trigger, r.route, r.requires_human, r.rationale
        ));
    }
    out.push_str(
        "\n## 二、审批裁决权限矩阵（APPROVAL_RESOLUTION_TABLE）\n\n\
         | 通道 | 审批范围 | 动作 | 允许 | 说明 |\n\
         |---|---|---|---|---|\n",
    );
    for r in APPROVAL_RESOLUTION_TABLE {
        out.push_str(&format!(
            "| `{}` | `{}` | `{}` | `{}` | {} |\n",
            r.channel, r.approval_scope, r.decision, r.allowed, r.rationale
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_ROLES: &[ConsoleAgentRole] = &[
        ConsoleAgentRole::Ceo,
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Memory,
        ConsoleAgentRole::Patrol,
        ConsoleAgentRole::Auditor,
    ];
    const ALL_TRIGGERS: &[ApprovalTrigger] = &[
        ApprovalTrigger::AskUser,
        ApprovalTrigger::AskAgent,
        ApprovalTrigger::WorkspacePathSandbox,
        ApprovalTrigger::DestructiveCapability,
        ApprovalTrigger::MemoryProposal,
        ApprovalTrigger::TaskCloseSelfOrChild,
    ];

    #[test]
    fn approval_authority_table_covers_full_cartesian_product_without_duplicates() {
        let mut seen = Vec::new();
        for rule in APPROVAL_AUTHORITY_TABLE {
            let key = (rule.role, rule.trigger);
            assert!(
                !seen.contains(&key),
                "duplicate rule for ({:?}, {:?})",
                rule.role,
                rule.trigger
            );
            seen.push(key);
        }
        for &role in ALL_ROLES {
            for &trigger in ALL_TRIGGERS {
                assert!(
                    lookup_approval_policy(role, trigger).is_some(),
                    "missing rule in APPROVAL_AUTHORITY_TABLE for ({role:?}, {trigger:?})"
                );
            }
        }
    }

    #[test]
    fn sandbox_exemption_and_escalation_routes_match_table_laws() {
        assert!(is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Explicit));
        assert!(is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Ceo));
        assert!(is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Memory));
        assert!(is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Auditor));
        assert!(!is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Implicit));
        assert!(!is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Patrol));

        assert_eq!(
            resolve_escalation_route(ConsoleAgentRole::Explicit, ApprovalTrigger::AskUser),
            (ApprovalRouteTarget::Human, true)
        );
        assert_eq!(
            resolve_escalation_route(ConsoleAgentRole::Implicit, ApprovalTrigger::AskUser),
            (ApprovalRouteTarget::Forbidden, false)
        );
        assert_eq!(
            resolve_escalation_route(ConsoleAgentRole::Implicit, ApprovalTrigger::AskAgent),
            (ApprovalRouteTarget::ProjectExplicit, false)
        );
    }

    #[test]
    fn resolution_guard_enforces_human_vs_internal_and_capability_boundaries() {
        // Human cannot approve internal agent-only approval
        assert!(authorize_approval_resolution(
            ApprovalChannel::Human,
            "approve",
            false,
            "proj-a:explicit",
            "proj-a:implicit",
            None,
        )
        .is_err());
        // Human CAN approve requires_human=true approval
        assert_eq!(
            authorize_approval_resolution(
                ApprovalChannel::Human,
                "approve",
                true,
                "human",
                "proj-a:explicit",
                Some(BlockedCapability::BulkDelete),
            ),
            Ok(ApprovalResolutionDirective::Proceed)
        );
        // Agent attempting to approve human-only BlockedCapability gets RefuseAndEscalateToHuman
        assert_eq!(
            authorize_approval_resolution(
                ApprovalChannel::Agent,
                "approve",
                false,
                "proj-a:explicit",
                "proj-a:implicit",
                Some(BlockedCapability::BulkDelete),
            ),
            Ok(ApprovalResolutionDirective::RefuseAndEscalateToHuman)
        );
    }

    #[test]
    fn markdown_and_json_exporters_emit_all_rules() {
        let md = export_approval_authority_matrix_markdown();
        assert!(md.contains("APPROVAL_AUTHORITY_TABLE"));
        assert!(md.contains("APPROVAL_RESOLUTION_TABLE"));
        assert!(md.contains("WorkspacePathSandbox"));
        let js = export_approval_authority_matrix_json();
        assert_eq!(
            js["authorityRules"].as_array().unwrap().len(),
            APPROVAL_AUTHORITY_TABLE.len()
        );
        assert_eq!(
            js["resolutionRules"].as_array().unwrap().len(),
            APPROVAL_RESOLUTION_TABLE.len()
        );
    }
}
