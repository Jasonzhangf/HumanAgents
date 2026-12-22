// @chip:circuit-pure

#[allow(unused_imports)]
use crate::z3k_ops::*;
use super::*;

pub(crate) fn format_acceptance_denial_message(
    kind: EngineeringAcceptanceFailureKind,
    facts: &EngineeringDeliveryAcceptanceFacts<'_>,
) -> String {
    let subj = facts.subject_label;
    let mut message = format!(
        "[验收门禁拒绝] `{subj}` 的审查事实不可用；拒绝结算。"
    );
    when(
        kind == EngineeringAcceptanceFailureKind::DecisionTableMismatch,
        || {
            message = format!(
                "[决策表拒绝] `{subj}` 的验收规则存在缺失或重叠匹配；拒绝结算。"
            );
        },
    );
    when(
        kind == EngineeringAcceptanceFailureKind::LiveChildrenInFlight,
        || {
            message = format_agent_error(
                AgentErrorCode::LiveChildrenBlockClose,
                &format!(
                    "[验收门禁拒绝] `{subj}` 仍有在途子任务（含独立 Reviewer / Worker）或未结案跨项目委托尚未收口，禁止提前标记为已完成。"
                ),
            );
        },
    );
    when(
        kind == EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve,
        || {
            let outcome_text = facts.delivery_outcome.map_or_else(
                || {
                    format!(
                        "[结构化交付结果拒绝] `{subj}` 缺少结构化 deliveryOutcome，不能凭摘要或 ReviewReceipt 验收。"
                    )
                },
                |outcome| {
                    format!(
                        "[结构化交付结果拒绝] `{subj}` 当前结构化交付结果为 `{}`（非 `verified_delivered`）。仅调查（investigated_only）、仅规划（plan_proposed）、待审查（executed_pending_review）、仅移交（handed_off）或已驳回（rejected）严禁把工程工单/任务标记为已解决交付。",
                        outcome.as_str()
                    )
                },
            );
            message = format_agent_error(AgentErrorCode::DeliveryOutcomeNotDelivered, &outcome_text);
        },
    );
    when(kind == EngineeringAcceptanceFailureKind::MissingReceipt, || {
        message = format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[验收门禁拒绝] 当前阶段：待验收交付。`{subj}` 属于需要独立审查的工程交付，缺失必填验收证据：`ReviewReceipt(verdict=\"ok\")` 与独立 `.md` 审查报告。\n可选下一步：\n1. 正常交付：由 Implicit 调用 `task.create(subagentRole=\"reviewer\", title=\"...\", directive=\"...\")`（无需创建内部 Review Ticket），由独立 Reviewer 调用 `review.write_report` 写入 `.md` 报告并 `turn.end(outcome=\"succeeded\", verdict=\"ok\", reportPath=\"...\", summary=\"...\")`；\n2. 退回/作废：改用 `ticket.reject(reason=\"...\")` 或 `task.close(outcome=\"stopped\", summary=\"...\")`。\n（详见内置 Skill `internal-collaboration-ticket`）"
            ),
        );
    });
    when(kind == EngineeringAcceptanceFailureKind::SelfSignedReceipt, || {
        message = format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[验收门禁拒绝] `{subj}` 的审查回执由执行任务自身签发（禁止自审自签）。必须派发独立的只读 Reviewer Task 执行审查并生成 `.md` 报告。"
            ),
        );
    });
    when(
        kind == EngineeringAcceptanceFailureKind::MismatchedReviewedTask,
        || {
            let rec_tgt = facts
                .latest_receipt
                .as_ref()
                .and_then(|r| r.receipt.reviewed_task_id.as_deref())
                .unwrap_or("unknown");
            message = format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                &format!(
                    "[验收门禁拒绝] `{subj}` 挂载的审查回执绑定目标为 `{rec_tgt}`，与当前待验收任务 `{}` 不匹配，拒绝串单冒用审查回执。",
                    facts.target_task_id.unwrap_or(subj)
                ),
            );
        },
    );
    when(
        kind == EngineeringAcceptanceFailureKind::CircuitBreakerTripped,
        || {
            let rec = &facts.latest_receipt.as_ref().expect("receipt present").receipt;
            let report_hint = rec
                .report_path
                .as_deref()
                .map(|p| format!("（独立审查报告：`{p}`）"))
                .unwrap_or_default();
            message = format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                &format!(
                    "[验收门禁拒绝] 当前阶段：审查已累计打回 {} 轮（已达 {} 轮熔断上限，禁止继续重派 Reviewer / Worker）。最新独立 Review（{} / {}）结论为 `{}`{}，未通过审查严禁标记为已解决。\n可选下一步：\n1. 调用 `turn.end(outcome=\"failed\", summary=\"...\")` 或 `ask.agent(question=\"...\")` 将核心分歧与最小可行方案交回显式 Agent / CEO 裁决；\n2. 若确认工单作废或无法继续，调用 `ticket.reject(reason=\"...\")` 退回派发者。\n（详见内置 Skill `internal-collaboration-ticket`）",
                    facts.rejected_rounds,
                    MAX_REVIEW_REJECT_ROUNDS,
                    rec.receipt_id,
                    rec.review_ticket_id.as_deref().unwrap_or(&rec.reviewer_task_id),
                    rec.verdict,
                    report_hint
                ),
            );
        },
    );
    when(kind == EngineeringAcceptanceFailureKind::LatestVerdictRejected, || {
        let rec = &facts.latest_receipt.as_ref().expect("receipt present").receipt;
        let report_hint = rec
            .report_path
            .as_deref()
            .map(|p| format!("（独立审查报告：`{p}`）"))
            .unwrap_or_default();
        message = format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[验收门禁拒绝] 当前阶段：审查打回待返工。最新独立 Review（{} / {}）结论为 `{}`{}，并未通过。\n可选下一步：\n1. 按审查报告逐项修复问题并验证后，重新派发 `task.create(subagentRole=\"reviewer\")` 生成新的独立 `.md` 报告并取得 `verdict=\"ok\"`；\n2. 若连续 {} 轮未收敛或确认无法继续，使用 `ticket.reject(reason=\"...\")` 或 `turn.end(outcome=\"failed\", ...)` 退回派发者。\n（详见内置 Skill `internal-collaboration-ticket`）",
                rec.receipt_id,
                rec.review_ticket_id.as_deref().unwrap_or(&rec.reviewer_task_id),
                rec.verdict,
                report_hint,
                MAX_REVIEW_REJECT_ROUNDS
            ),
        );
    });
    when(
        kind == EngineeringAcceptanceFailureKind::StaleDeliveryVersion,
        || {
            let rec = &facts.latest_receipt.as_ref().expect("receipt present").receipt;
            message = format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                &format!(
                    "[验收门禁拒绝] `{subj}` 的审查回执 `{}` 已失效：审查时的交付版本为 v{}，但后续又发生了代码/文件修改（当前版本 v{}）。修改后必须重新派发独立 Reviewer Task 对最新交付版本生成 `.md` 审查回执。",
                    rec.receipt_id,
                    rec.reviewed_delivery_version.unwrap_or(0),
                    facts.current_delivery_version
                ),
            );
        },
    );
    when(kind == EngineeringAcceptanceFailureKind::InvalidReportFile, || {
        let rf = facts.latest_receipt.as_ref().expect("receipt present");
        message = format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[验收门禁拒绝] 审查回执 `{}` 的独立 `.md` 报告校验失败：{}\n请派发独立 Reviewer 调用 `review.write_report` 生成有效 `.md` 报告并签发回执。\n（详见内置 Skill `internal-collaboration-ticket`）",
                rf.receipt.receipt_id,
                rf.report_fact.describe_failure()
            ),
        );
    });
    message
}
