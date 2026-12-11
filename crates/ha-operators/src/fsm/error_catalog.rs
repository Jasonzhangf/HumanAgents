//! Single-source table-driven Agent interception & permission error catalog (`@table:error_codes`).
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
        why: "当前角色的工具白名单未开放该工具（如 Explicit 禁止写文件/派发 Subagent，Reviewer/Auditor/Memory 严格只读）",
        next_step: "仅调用当前角色允许的工具；需要改代码或执行写操作时，由 Explicit/Implicit 通过 ticket.create 或 task.create 委派具备写域的执行者",
    },
    AgentErrorSpec {
        code: AgentErrorCode::DesignWriteScopeDenied,
        code_str: "HA-ERR-PERM-002",
        category: AgentErrorCategory::WriteScope,
        title: "Design 模式写域保护",
        why: "Design 会审模式下项目源码严格只读，仅允许写入或编辑指定的共享设计文档",
        next_step: "将修改限制在 writeScope 列出的设计文档路径；如需改代码，待会审定稿后转为工程 Ticket 派发 Worker",
    },
    AgentErrorSpec {
        code: AgentErrorCode::WriteScopeLeaseDenied,
        code_str: "HA-ERR-PERM-003",
        category: AgentErrorCategory::WriteScope,
        title: "租约写域一致性拒绝",
        why: "当前任务的执行 holder 角色在 ROLE_SCOPE_AND_TOOL_TABLE 中不具备持有 writeScope 写域租约的权限",
        next_step: "仅将非空 writeScope 派发给具备写域权限的 Worker / Implicit / Patrol / DesignAuthor；只读角色（Planner / Reviewer / Auditor）与显式管理角色（Explicit / CEO）请保持 writeScope 为空",
    },
    AgentErrorSpec {
        code: AgentErrorCode::SandboxBulkDeleteDenied,
        code_str: "HA-ERR-PERM-004",
        category: AgentErrorCategory::Permission,
        title: "危险/批量删除命令拦截",
        why: "批量删除或高危系统命令属于人工专属能力，沙盒自动拦截且不可由 Agent 自批放行",
        next_step: "停止重试该命令，改用精确单文件清理或调用 ask.user / permission.request 明确说明原因交由人类处理",
    },
    AgentErrorSpec {
        code: AgentErrorCode::SandboxPathOutsideWorkspace,
        code_str: "HA-ERR-PERM-005",
        category: AgentErrorCategory::WriteScope,
        title: "写入路径越出工作区/写域",
        why: "目标路径不在当前项目工作区、linked git worktree 或已授权写域范围内",
        next_step: "将写入限制在分配的 worktree / writeScope 内，或先通过 permission.request 向所属显式/人类申请目录授权",
    },
    AgentErrorSpec {
        code: AgentErrorCode::TaskCloseForbidden,
        code_str: "HA-ERR-PERM-006",
        category: AgentErrorCategory::Permission,
        title: "无权关闭该任务",
        why: "子任务或外部派发任务仅允许发起方（creator/Explicit/CEO）验收关闭，执行方（Implicit/Worker）无权自闭",
        next_step: "执行完成后调用 turn.end(outcome=\"succeeded\"|\"failed\", summary=\"...\") 交回发起方验收，或调用 task.handoff(toOwner=..., stage=..., reason=...) 移交责任人；不要重复调用 task.close",
    },
    AgentErrorSpec {
        code: AgentErrorCode::CrossProjectAccessDenied,
        code_str: "HA-ERR-PERM-007",
        category: AgentErrorCategory::ScopeIsolation,
        title: "跨项目作用域越界拒绝",
        why: "除 CEO 外，项目内 Agent 禁止直接读写、派单或路由到其他项目的任务、Ticket 或 Bug",
        next_step: "仅操作本项目内对象；若确需跨项目协作，向目标项目显式 Agent 发起请求或升级给 CEO 协调",
    },
    AgentErrorSpec {
        code: AgentErrorCode::SubticketRequiresEngineeringTicket,
        code_str: "HA-ERR-GATE-002",
        category: AgentErrorCategory::CouplingGate,
        title: "三层类别耦合拒绝（轻量子票不可承载工程任务）",
        why: "Debug/Dev/Work 工程类任务禁止在无有效 Bug/Feature 锚点下挂在轻量 Ticket（kind=subticket/simple/fast/task）或空票上绕过建档与独立审查",
        next_step: "显式 Agent / CEO 请先调用 bug.create 建档，再调用 ticket.create(kind=\"bug\"|\"debug\"|\"feature\"|\"dev\"|\"work\", bugIds=[...]) 建立工程类 Ticket（或在 task.create 中直接传入有效开放 bugIds）；隐式 Agent 请绑定活跃工程票或调用 ask.agent / turn.end(outcome=\"failed\", summary=\"...\") 退回显式 Agent 补建工程 Ticket",
    },
    AgentErrorSpec {
        code: AgentErrorCode::BugTicketConservationBlocksTurnEnd,
        code_str: "HA-ERR-GATE-003",
        category: AgentErrorCategory::CouplingGate,
        title: "CrossObjectTable Bug-Ticket 守恒拒绝停机",
        why: "当前显式 Agent 名下仍挂有未解决的 Bug，且没有任何隐式 Agent 或下游活跃 Ticket 在运行",
        next_step: "先拆解并派发下一步 Ticket 给隐式 Agent 执行，或调用 ask.user 请人类拍板后再结束本轮",
    },
    AgentErrorSpec {
        code: AgentErrorCode::ActiveTicketBlocksTurnEnd,
        code_str: "HA-ERR-GATE-004",
        category: AgentErrorCategory::CouplingGate,
        title: "CrossObjectTable 守恒拒绝停机（存在活跃 Ticket）",
        why: "当前任务或主会话名下仍有未结案的活跃 Ticket 且无在途委派，严禁静默以 succeeded 结束",
        next_step: "先调用 ticket.resolve / ticket.reject 结案，或调用 task.create 派发后续执行",
    },
    AgentErrorSpec {
        code: AgentErrorCode::ExecutionAuthorityUnassigned,
        code_str: "HA-ERR-GATE-005",
        category: AgentErrorCategory::CouplingGate,
        title: "CrossObjectTable 执行权守恒拒绝停机",
        why: "当前任务尚未关闭（stage != closed）且无任何在途子任务或跨项目 Ticket，执行权仍停留在当前 Agent 手中",
        next_step: "选择合法出口：1) task.create / task.handoff / ticket.create 移交执行权；2) ask.user 移交人类；3) task.close 正式关闭",
    },
    AgentErrorSpec {
        code: AgentErrorCode::ErpReviewReceiptMissing,
        code_str: "HA-ERR-GATE-006",
        category: AgentErrorCategory::CouplingGate,
        title: "ERP 验收门禁拒绝（缺失独立 Review 回执）",
        why: "工程类交付任务缺少独立只读 Reviewer 的 ReviewReceipt(verdict=\"ok\") 与独立 .md 审查报告路径",
        next_step: "正常交付请先派发独立只读 Reviewer（task.create(subagentRole=\"reviewer\", ...)）调用 review.write_report + turn.end(verdict=\"ok\", reportPath=\"...\") 生成回执；若已达 2 轮审查打回熔断或无法收敛，请调用 ask.agent 或 turn.end(outcome=\"failed\", summary=\"...\") / ticket.reject 交回上一级裁决",
    },
    AgentErrorSpec {
        code: AgentErrorCode::TicketTerminalNoRollback,
        code_str: "HA-ERR-GATE-007",
        category: AgentErrorCategory::CouplingGate,
        title: "ERP 工单状态机拒绝（终态不可直接回退为执行态）",
        why: "Ticket 已处于终态（Resolved / Rejected），禁止直接更新回 InProgress / Triaged",
        next_step: "若仅补充记录请调用 ticket.update(ticketId=..., note=\"...\") 且不要传 status；如需重开返工请调用 ticket.update(ticketId=..., status=\"open\", note=\"...\") 先重开为 open，或调用 ticket.create 新建后续 Ticket 承接",
    },
    AgentErrorSpec {
        code: AgentErrorCode::LiveChildrenBlockClose,
        code_str: "HA-ERR-FSM-001",
        category: AgentErrorCategory::FsmGuard,
        title: "存在在途子任务或未结案跨项目 Ticket",
        why: "父任务名下仍有未结束的子任务或跨项目 Ticket，直接关闭会导致下游失联",
        next_step: "等待或先关闭/回收全部在途子任务与关联 Ticket 后，再调用 task.close",
    },
    AgentErrorSpec {
        code: AgentErrorCode::TaskTerminalMutationForbidden,
        code_str: "HA-ERR-FSM-002",
        category: AgentErrorCategory::FsmGuard,
        title: "终态/已归档任务不可直接改写阶段",
        why: "任务已关闭或进入终态，直接修改 stage/status 无法恢复执行租约",
        next_step: "使用 task.resume 重开入口或调用 task.create 新建任务承接后续工作",
    },
    AgentErrorSpec {
        code: AgentErrorCode::MissingRequiredSummary,
        code_str: "HA-ERR-INPUT-001",
        category: AgentErrorCategory::InputValidation,
        title: "缺少必填 summary 参数",
        why: "调用 task.close 必须提供非空 summary（说明目标、过程与结果），以写入最终 checkpoint",
        next_step: "补充非空 summary 后重新调用 task.close",
    },
    AgentErrorSpec {
        code: AgentErrorCode::InvalidInput,
        code_str: "HA-ERR-INPUT-002",
        category: AgentErrorCategory::InputValidation,
        title: "工具入参校验失败",
        why: "缺少必填字段、字段格式非法或当前状态下不允许该参数值",
        next_step: "核对工具参数说明与报错详情，修正参数后重试",
    },
    AgentErrorSpec {
        code: AgentErrorCode::ResourceNotFound,
        code_str: "HA-ERR-INPUT-003",
        category: AgentErrorCategory::InputValidation,
        title: "目标对象不存在",
        why: "指定的 taskId / ticketId / bugId / projectId / machine 在当前真源中不存在",
        next_step: "先通过 scope.status、task.inspect、ticket.list 或 bug.search 核实有效 ID 后重试",
    },
    AgentErrorSpec {
        code: AgentErrorCode::OperationFailed,
        code_str: "HA-ERR-EXEC-001",
        category: AgentErrorCategory::CouplingGate,
        title: "执行或外部调用失败",
        why: "持久化写入、状态迁移或远端节点代理调用返回失败",
        next_step: "查看报错详情，检查状态机前提条件或目标节点在线状态后再决定重试或调用 ask.agent 上报",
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
    if d.is_empty() {
        format!(
            "[错误码 {} · {}] {} | 允许的下一步：{}",
            spec.code_str, spec.title, spec.why, spec.next_step
        )
    } else {
        format!(
            "[错误码 {} · {}] {}（详情：{}）| 允许的下一步：{}",
            spec.code_str, spec.title, spec.why, d, spec.next_step
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn error_catalog_covers_all_codes_with_unique_ids_and_nonempty_guidance() {
        let mut seen = HashSet::new();
        for spec in AGENT_ERROR_CATALOG {
            assert!(seen.insert(spec.code_str), "duplicate code {}", spec.code_str);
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
                            "AGENT_ERROR_CATALOG[{}] next_step references phantom tool `{tok}` not in OPERATION_CONTRACT_TABLE: {}",
                            spec.code_str,
                            spec.next_step
                        );
                    }
                }
            }
        }
    }
}
