// @chip:circuit-pure
//! Single-source table-driven Agent interception & permission error catalog (declarative error catalog).
//! Every permission denial, write-scope rejection, FSM guard, and cross-object gate formats its
//! message through `format_agent_error` so the Agent always receives an exact error code, root
//! cause, and actionable next step instead of guessing.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentErrorCategory {
    Permission,
    WriteScope,
    FsmGuard,
    CouplingGate,
    ScopeIsolation,
    InputValidation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AgentErrorCode {
    RoleToolNotAllowed,
    DesignWriteScopeDenied,
    WriteScopeLeaseDenied,
    SandboxBulkDeleteDenied,
    SandboxPathOutsideWorkspace,
    TaskCloseForbidden,
    CrossProjectAccessDenied,
    SubticketRequiresEngineeringTicket,
    BugTicketConservationBlocksTurnEnd,
    ActiveTicketBlocksTurnEnd,
    ExecutionAuthorityUnassigned,
    ErpReviewReceiptMissing,
    TicketTerminalNoRollback,
    DeliveryOutcomeNotDelivered,
    LiveChildrenBlockClose,
    TaskTerminalMutationForbidden,
    MissingRequiredSummary,
    InvalidInput,
    ResourceNotFound,
    OperationFailed,
}

#[derive(Debug, Clone, Copy)]
pub struct AgentErrorSpec {
    pub code: AgentErrorCode,
    pub code_str: &'static str,
    pub category: AgentErrorCategory,
    pub title: &'static str,
    pub why: &'static str,
    pub next_step: &'static str,
}

// @table:decisions module=fsm object=AgentErrorCode
pub const AGENT_ERROR_CATALOG: &[AgentErrorSpec] = &[
    AgentErrorSpec {
        code: AgentErrorCode::RoleToolNotAllowed,
        code_str: "HA-ERR-PERM-001",
        category: AgentErrorCategory::Permission,
        title: "角色工具白名单拒绝",
        why: "当前角色的工具白名单未开放该工具（如 Explicit/CEO 作为主 Leader 禁止直接写文件，Reviewer/Auditor/Memory 严格只读）",
        next_step: "仅调用当前角色允许的工具；需要改代码或执行写操作时，由 Leader 通过 swarm.op(action=\"spawn\", role=\"worker\", writeScope=[...]) 委派 Worker（或多任务时 swarm.op(action=\"spawn\", role=\"lead\", ...) 指认新 Sub-Leader）",
    },
    AgentErrorSpec {
        code: AgentErrorCode::DesignWriteScopeDenied,
        code_str: "HA-ERR-PERM-002",
        category: AgentErrorCategory::WriteScope,
        title: "Design 模式写域保护",
        why: "Design 会审模式下项目源码严格只读，仅允许写入或编辑指定的共享设计文档",
        next_step: "将修改限制在 writeScope 列出的设计文档路径；如需改代码，待会审定稿后通过 swarm.op(action=\"spawn\", role=\"worker\", ...) 派发执行",
    },
    AgentErrorSpec {
        code: AgentErrorCode::WriteScopeLeaseDenied,
        code_str: "HA-ERR-PERM-003",
        category: AgentErrorCategory::WriteScope,
        title: "只读角色写域拒绝",
        why: "当前任务的执行 holder 角色在 SWARM_ROLE_POLICY_TABLE 中为只读或非代码写域角色，不允许携带代码 writeScope",
        next_step: "只读角色（Reviewer / Auditor / Memory）请保持 writeScope 为空；需要改代码请派发 Worker / Implicit / Explicit / CEO 等可写角色",
    },
    AgentErrorSpec {
        code: AgentErrorCode::SandboxBulkDeleteDenied,
        code_str: "HA-ERR-PERM-004",
        category: AgentErrorCategory::Permission,
        title: "危险/批量删除命令拦截",
        why: "批量删除或高危系统命令属于人工专属能力，沙盒自动拦截且不可由 Agent 自批放行",
        next_step: "停止重试该命令，改用精确单文件清理或调用 user.op(action=\"ask\") / escalate.op(action=\"request_permission\") 明确说明原因交由人类处理",
    },
    AgentErrorSpec {
        code: AgentErrorCode::SandboxPathOutsideWorkspace,
        code_str: "HA-ERR-PERM-005",
        category: AgentErrorCategory::WriteScope,
        title: "写入路径越出工作区/写域",
        why: "目标路径不在当前项目工作区、linked git worktree 或已授权写域范围内",
        next_step: "将写入限制在分配的 worktree / writeScope 内，或先通过 escalate.op(action=\"request_permission\") 申请目录授权",
    },
    AgentErrorSpec {
        code: AgentErrorCode::TaskCloseForbidden,
        code_str: "HA-ERR-PERM-006",
        category: AgentErrorCategory::Permission,
        title: "无权关闭该任务",
        why: "子任务或外部派发任务仅允许发起方 Leader（creator/Explicit/CEO）验收关闭，执行方（Sub-Leader/Worker）无权自闭",
        next_step: "执行完成后直接调用 turn.end(outcome=\"succeeded\"|\"failed\", summary=\"...\") 将结果交回上游 Leader 验收；不要调用 task.op(action=\"close\")",
    },
    AgentErrorSpec {
        code: AgentErrorCode::CrossProjectAccessDenied,
        code_str: "HA-ERR-PERM-007",
        category: AgentErrorCategory::ScopeIsolation,
        title: "跨项目作用域越界拒绝",
        why: "除 CEO 外，项目内 Agent 禁止直接读写或路由到其他项目内部执行槽位",
        next_step: "仅操作本项目内对象；若确需跨项目协作，通过 ledger.op(action=\"ticket_create\") 或 swarm.op(action=\"send\") 向目标项目显式 Leader 发起请求",
    },
    AgentErrorSpec {
        code: AgentErrorCode::SubticketRequiresEngineeringTicket,
        code_str: "HA-ERR-GATE-002",
        category: AgentErrorCategory::CouplingGate,
        title: "工单绑定校验拒绝",
        why: "显式传入的 ticketId 或 bugIds 状态非法（如引用了不存在或已终态的记录）",
        next_step: "通过 swarm.op(action=\"list\") 或 ledger.op(action=\"bug_search\") 核实有效单号，或省略前置 ticketId / bugIds 由运行时自动绑定追踪",
    },
    AgentErrorSpec {
        code: AgentErrorCode::BugTicketConservationBlocksTurnEnd,
        code_str: "HA-ERR-GATE-003",
        category: AgentErrorCategory::CouplingGate,
        title: "未结案 Bug 关联校验",
        why: "关联 Bug 名下仍存在活跃在途 Ticket，尚不可直接将 Bug 标为已关闭",
        next_step: "先通过 ledger.op(action=\"ticket_resolve\") / ledger.op(action=\"ticket_reject\") 收口关联活跃 Ticket，再调用 ledger.op(action=\"bug_update\") 更新 Bug 终态",
    },
    AgentErrorSpec {
        code: AgentErrorCode::ActiveTicketBlocksTurnEnd,
        code_str: "HA-ERR-GATE-004",
        category: AgentErrorCategory::CouplingGate,
        title: "入站工单守恒拒绝结案（存在未结案入站 Ticket）",
        why: "主会话绑定的入站 Ticket 尚未结案且无专职执行任务承接，禁止直接 task.close 丢弃工单回执",
        next_step: "若仅让出推理槽位请调用 turn.end；若需正式关闭主任务请先调用 ledger.op(action=\"ticket_resolve\") / ledger.op(action=\"ticket_reject\") 结案或调用 swarm.op(action=\"spawn\") 派发执行",
    },
    AgentErrorSpec {
        code: AgentErrorCode::ExecutionAuthorityUnassigned,
        code_str: "HA-ERR-GATE-005",
        category: AgentErrorCategory::CouplingGate,
        title: "执行权校验提示",
        why: "当前任务尚未满足正式结案条件",
        next_step: "如需让出槽位等待或休眠请调用 turn.end；如需派发执行请调用 swarm.op(action=\"spawn\")；如需正式关闭请调用 task.op(action=\"close\")",
    },
    AgentErrorSpec {
        code: AgentErrorCode::ErpReviewReceiptMissing,
        code_str: "HA-ERR-GATE-006",
        category: AgentErrorCategory::CouplingGate,
        title: "结案验收门禁拒绝（缺失独立 Review 回执）",
        why: "代码/调试交付在结案出口（ticket.resolve / task.close）缺少独立只读 Reviewer 的 ReviewReceipt(verdict=\"ok\") 与独立 .md 审查报告路径",
        next_step: "请先调用 swarm.op(action=\"spawn\", role=\"reviewer\", ...) 派发独立只读 Reviewer 执行 vdag.exec 或 task.op(action=\"write_review\") + turn.end(verdict=\"ok\", reportPath=\"...\") 生成回执；若已达 10 轮审查打回无法收敛，请调用 ledger.op(action=\"ticket_reject\") 或 user.op(action=\"ask\") 交由上游/人类裁决",
    },
    AgentErrorSpec {
        code: AgentErrorCode::TicketTerminalNoRollback,
        code_str: "HA-ERR-GATE-007",
        category: AgentErrorCategory::CouplingGate,
        title: "工单状态机拒绝（终态不可直接回退为执行态）",
        why: "Ticket 已处于终态（Resolved / Rejected），禁止直接更新回 InProgress / Triaged",
        next_step: "若仅补充记录请调用 ledger.op(action=\"ticket_update\", ticketId=..., note=\"...\") 且不要传 status；如需重开返工请调用 ledger.op(action=\"ticket_update\", ticketId=..., status=\"open\", note=\"...\") 先重开为 open，或调用 ledger.op(action=\"ticket_create\") 新建后续 Ticket 承接",
    },
    AgentErrorSpec {
        code: AgentErrorCode::DeliveryOutcomeNotDelivered,
        code_str: "HA-ERR-GATE-008",
        category: AgentErrorCategory::CouplingGate,
        title: "结构化交付结果未达已验证交付",
        why: "当前任务或工单的结构化交付结果不是 verified_delivered，不可按成功交付结案",
        next_step: "若代码改动已完成请先经独立只读 Reviewer 验收后以 verified_delivered 结案；若受阻或未完成，请通过 task.op(action=\"close\", outcome=\"stopped\"|\"failed\") 如实关闭，或调用 user.op(action=\"ask\") 交由人类裁决",
    },
    AgentErrorSpec {
        code: AgentErrorCode::LiveChildrenBlockClose,
        code_str: "HA-ERR-FSM-001",
        category: AgentErrorCategory::FsmGuard,
        title: "存在在途子任务或未结案跨项目 Ticket",
        why: "父任务名下仍有未结束的 Swarm 子任务或跨项目 Ticket，直接关闭会导致下游失联",
        next_step: "先调用 turn.end 让出槽位等待在途子任务回调，待全部子任务与关联 Ticket 收口后再调用 task.op(action=\"close\")",
    },
    AgentErrorSpec {
        code: AgentErrorCode::TaskTerminalMutationForbidden,
        code_str: "HA-ERR-FSM-002",
        category: AgentErrorCategory::FsmGuard,
        title: "终态/已归档任务不可直接改写阶段",
        why: "任务已关闭或进入终态，直接修改 stage/status 无法恢复执行租约",
        next_step: "使用 swarm.op(action=\"send\", taskId=..., message=\"...\") 唤醒重开，或调用 swarm.op(action=\"spawn\") 新建任务承接后续工作",
    },
    AgentErrorSpec {
        code: AgentErrorCode::MissingRequiredSummary,
        code_str: "HA-ERR-INPUT-001",
        category: AgentErrorCategory::InputValidation,
        title: "缺少必填 summary 参数",
        why: "调用 task.close 或 turn.end 必须提供非空 summary（说明目标、过程与结果），以写入 checkpoint",
        next_step: "补充非空 summary 后重新调用 task.op(action=\"close\") 或 turn.end",
    },
    AgentErrorSpec {
        code: AgentErrorCode::InvalidInput,
        code_str: "HA-ERR-INPUT-002",
        category: AgentErrorCategory::InputValidation,
        title: "工具入参校验失败",
        why: "缺少必填字段、字段格式非法或当前状态下不允许该参数值",
        next_step: "核对工具参数说明与报错详情（必要时调用 edge.op(action=\"tool_help\")），修正参数后重试",
    },
    AgentErrorSpec {
        code: AgentErrorCode::ResourceNotFound,
        code_str: "HA-ERR-INPUT-003",
        category: AgentErrorCategory::InputValidation,
        title: "目标对象不存在",
        why: "指定的 taskId / ticketId / bugId / projectId / machine 在当前真源中不存在",
        next_step: "先通过 swarm.op(action=\"list\")、swarm.op(action=\"read\") 或 ledger.op(action=\"bug_search\") 核实有效 ID 后重试",
    },
    AgentErrorSpec {
        code: AgentErrorCode::OperationFailed,
        code_str: "HA-ERR-EXEC-001",
        category: AgentErrorCategory::CouplingGate,
        title: "执行或外部调用失败",
        why: "持久化写入、状态迁移或远端节点代理调用返回失败",
        next_step: "查看报错详情，检查状态机前提条件或目标节点在线状态后再决定重试或调用 escalate.op(action=\"ask_agent\") 上报",
    },
];

pub fn lookup_agent_error(code: AgentErrorCode) -> &'static AgentErrorSpec {
    AGENT_ERROR_CATALOG
        .iter()
        .find(|s| s.code == code)
        .expect("AGENT_ERROR_CATALOG covers every AgentErrorCode")
}

pub fn format_agent_error(code: AgentErrorCode, detail: &str) -> String {
    let spec = lookup_agent_error(code);
    let d = detail.trim();
    let without_detail = || {
        format!(
            "[错误码 {} · {}] {} | 允许的下一步：{}",
            spec.code_str, spec.title, spec.why, spec.next_step
        )
    };
    let with_detail = || {
        format!(
            "[错误码 {} · {}] {}（详情：{}）| 允许的下一步：{}",
            spec.code_str, spec.title, spec.why, d, spec.next_step
        )
    };
    d.is_empty()
        .then(without_detail)
        .unwrap_or_else(with_detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn error_catalog_covers_all_codes_with_unique_ids_and_nonempty_guidance() {
        let mut seen = HashSet::new();
        for spec in AGENT_ERROR_CATALOG {
            assert!(
                seen.insert(spec.code_str),
                "duplicate code {}",
                spec.code_str
            );
            assert!(!spec.title.trim().is_empty());
            assert!(!spec.why.trim().is_empty());
            assert!(!spec.next_step.trim().is_empty());
        }
        let msg = format_agent_error(AgentErrorCode::RoleToolNotAllowed, "edit_file");
        assert!(msg.contains("HA-ERR-PERM-001"));
        assert!(msg.contains("允许的下一步"));
    }

    #[test]
    fn error_catalog_next_steps_only_reference_real_contract_tools() {
        let valid_tools: HashSet<&str> = ha_config::OPERATION_CONTRACT_TABLE
            .iter()
            .filter(|r| r.expose_to_model)
            .map(|r| r.name)
            .collect();
        for spec in AGENT_ERROR_CATALOG {
            for raw_tok in spec
                .next_step
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
            {
                let tok = raw_tok.trim_matches('.');
                if let Some((lhs, rhs)) = tok.split_once('.') {
                    if !lhs.is_empty()
                        && !rhs.is_empty()
                        && !rhs.contains('.')
                        && lhs.chars().all(|c| c.is_ascii_lowercase() || c == '_')
                        && rhs.chars().all(|c| c.is_ascii_lowercase() || c == '_')
                    {
                        assert!(
                            valid_tools.contains(tok),
                            "AGENT_ERROR_CATALOG[{}] next_step references hidden/phantom tool `{tok}` not exposed in OPERATION_CONTRACT_TABLE: {}",
                            spec.code_str,
                            spec.next_step
                        );
                    }
                }
            }
        }
    }
}
