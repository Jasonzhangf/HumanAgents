// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::cmp;

// ---------------------------------------------------------------------------
// 4b. Urgent Item Action Guidance Table (`URGENT_ACTION_GUIDANCE_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UrgentItemKind {
    AskUser,
    Approval,
    DesignPausedForHuman,
    DeadUpstream,
    PendingReview,
    Failed,
}

impl UrgentItemKind {
    pub fn from_str_loose(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase();
        let s = normalized.as_str();
        cmp::eq(s, "ask_user")
            .then_some(Self::AskUser)
            .or_else(|| cmp::eq(s, "approval").then_some(Self::Approval))
            .or_else(|| cmp::eq(s, "design_paused_for_human").then_some(Self::DesignPausedForHuman))
            .or_else(|| cmp::eq(s, "dead_upstream").then_some(Self::DeadUpstream))
            .or_else(|| cmp::eq(s, "pending_review").then_some(Self::PendingReview))
            .or_else(|| cmp::eq(s, "failed").then_some(Self::Failed))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UrgentHandlerKind {
    Human,
    Agent,
}

impl UrgentHandlerKind {
    pub const fn as_str(self) -> &'static str {
        const HANDLER_NAMES: [&str; 2] = ["human", "agent"];
        HANDLER_NAMES[self as usize]
    }
}

#[derive(Debug, Clone, Copy)]
pub struct UrgentActionGuidanceRow {
    pub item_kind: UrgentItemKind,
    pub handler_kind: UrgentHandlerKind,
    pub status_label: &'static str,
    pub expected_input: &'static str,
    pub read_only: bool,
}

/// @table:decisions object=UrgentActionGuidance module=project_center_op
pub const URGENT_ACTION_GUIDANCE_TABLE: &[UrgentActionGuidanceRow] = &[
    UrgentActionGuidanceRow {
        item_kind: UrgentItemKind::AskUser,
        handler_kind: UrgentHandlerKind::Human,
        status_label: "需要你回复",
        expected_input: "请回答上方问题或选择预设选项",
        read_only: false,
    },
    UrgentActionGuidanceRow {
        item_kind: UrgentItemKind::Approval,
        handler_kind: UrgentHandlerKind::Human,
        status_label: "待人工审批",
        expected_input: "请批准或拒绝该请求，可附说明",
        read_only: false,
    },
    UrgentActionGuidanceRow {
        item_kind: UrgentItemKind::DesignPausedForHuman,
        handler_kind: UrgentHandlerKind::Human,
        status_label: "设计方案待裁决",
        expected_input: "请确认当前设计方案或补充修改意见",
        read_only: false,
    },
    UrgentActionGuidanceRow {
        item_kind: UrgentItemKind::DeadUpstream,
        handler_kind: UrgentHandlerKind::Agent,
        status_label: "依赖阻塞",
        expected_input: "系统内部自动处理（深度审计与交互 Agent 协调清理），仅提供只读观测",
        read_only: true,
    },
    UrgentActionGuidanceRow {
        item_kind: UrgentItemKind::PendingReview,
        handler_kind: UrgentHandlerKind::Agent,
        status_label: "内部待审",
        expected_input: "系统内部由父任务或独立 Reviewer 自动裁决，无需人工验收，仅提供只读观测",
        read_only: true,
    },
    UrgentActionGuidanceRow {
        item_kind: UrgentItemKind::Failed,
        handler_kind: UrgentHandlerKind::Agent,
        status_label: "异常未闭环",
        expected_input: "系统内部由交互 Agent / 隐式 Leader 自动处理或止损，仅提供只读观测",
        read_only: true,
    },
];

pub fn evaluate_urgent_action_guidance(
    item_kind: UrgentItemKind,
) -> Result<&'static UrgentActionGuidanceRow, String> {
    appsdk_table_engine::find_rule(URGENT_ACTION_GUIDANCE_TABLE, |r| r.item_kind == item_kind)
        .map_err(|code| format!("URGENT_ACTION_GUIDANCE_TABLE conflict: {code}"))?
        .ok_or_else(|| {
            format!(
                "URGENT_ACTION_GUIDANCE_TABLE missing rule for {:?}",
                item_kind
            )
        })
}
