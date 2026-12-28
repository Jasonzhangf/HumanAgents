use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectCenterTabRow {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub mobile_primary: bool,
    pub is_default: bool,
}

// @table:protocols object=ProjectCenterTab kind=project_center_tabs module=project_center_op
pub const PROJECT_CENTER_TABS_TABLE: &[ProjectCenterTabRow] = &[
    ProjectCenterTabRow {
        id: "overview",
        label: "总览",
        group: "primary",
        mobile_primary: true,
        is_default: true,
    },
    ProjectCenterTabRow {
        id: "board",
        label: "任务板",
        group: "primary",
        mobile_primary: true,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "members",
        label: "成员",
        group: "primary",
        mobile_primary: true,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "graph",
        label: "执行图",
        group: "primary",
        mobile_primary: true,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "design",
        label: "Design",
        group: "secondary",
        mobile_primary: false,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "bugs",
        label: "Bugs",
        group: "secondary",
        mobile_primary: false,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "tickets",
        label: "Tickets",
        group: "secondary",
        mobile_primary: false,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "patrol",
        label: "Patrol",
        group: "secondary",
        mobile_primary: false,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "browser",
        label: "Browser",
        group: "secondary",
        mobile_primary: false,
        is_default: false,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberStatusUiMetaRow {
    pub key: &'static str,
    pub label: &'static str,
    pub badge_cls: &'static str,
    pub healthy: bool,
}

// @table:protocols object=MemberBusinessStatus kind=member_business_status_ui module=project_center_op dir=ui
pub const MEMBER_BUSINESS_STATUS_UI_TABLE: &[MemberStatusUiMetaRow] = &[
    MemberStatusUiMetaRow {
        key: "executing",
        label: "执行中",
        badge_cls: "pc-biz-executing",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "waiting_dependency",
        label: "等待依赖",
        badge_cls: "pc-biz-waiting",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "submitted",
        label: "已提交",
        badge_cls: "pc-biz-submitted",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "pending_review",
        label: "待审查",
        badge_cls: "pc-biz-review",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "completed",
        label: "已完成",
        badge_cls: "pc-biz-completed",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "idle",
        label: "空闲",
        badge_cls: "pc-biz-idle",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "failed",
        label: "异常",
        badge_cls: "pc-biz-failed",
        healthy: false,
    },
];

// @table:protocols object=MemberRuntimeStatus kind=member_runtime_status_ui module=project_center_op dir=ui
pub const MEMBER_RUNTIME_STATUS_UI_TABLE: &[MemberStatusUiMetaRow] = &[
    MemberStatusUiMetaRow {
        key: "running",
        label: "运行中",
        badge_cls: "pc-rt-running",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "not_started",
        label: "未启动",
        badge_cls: "pc-rt-not-started",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "released",
        label: "已释放",
        badge_cls: "pc-rt-released",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "offline",
        label: "失联",
        badge_cls: "pc-rt-offline",
        healthy: false,
    },
];

pub fn export_project_center_ui_schema_json() -> Value {
    let tabs = Value::Array(
        PROJECT_CENTER_TABS_TABLE
            .iter()
            .map(|row| {
                json!({
                    "id": row.id,
                    "label": row.label,
                    "group": row.group,
                    "mobilePrimary": row.mobile_primary,
                    "default": row.is_default,
                })
            })
            .collect(),
    );
    let mut business = Map::new();
    for row in MEMBER_BUSINESS_STATUS_UI_TABLE {
        business.insert(
            row.key.to_string(),
            json!({
                "label": row.label,
                "badgeCls": row.badge_cls,
                "healthy": row.healthy,
            }),
        );
    }
    let mut runtime = Map::new();
    for row in MEMBER_RUNTIME_STATUS_UI_TABLE {
        runtime.insert(
            row.key.to_string(),
            json!({
                "label": row.label,
                "badgeCls": row.badge_cls,
                "healthy": row.healthy,
            }),
        );
    }
    json!({
        "projectCenterTabs": tabs,
        "memberBusinessStatuses": business,
        "memberRuntimeStatuses": runtime,
    })
}

