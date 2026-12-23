use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailedTaskOverviewVisibility {
    Hide,
    HideSuperseded,
    ShowWithLiveHandling,
    ShowNeedsInternalRecovery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailedTaskOverviewVisibilityFacts {
    pub is_failed_or_stopped_unclosed: bool,
    pub has_dead_ancestor: bool,
    pub superseded_by_newer_sibling: bool,
    pub parent_is_actively_handling: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct FailedTaskOverviewVisibilityRule {
    pub is_failed_or_stopped_unclosed: Option<bool>,
    pub has_dead_ancestor: Option<bool>,
    pub superseded_by_newer_sibling: Option<bool>,
    pub parent_is_actively_handling: Option<bool>,
    pub visibility: FailedTaskOverviewVisibility,
}

/// @table:decisions object=FailedTaskOverviewVisibility module=project_center_op
/// Retires superseded failed attempts once a newer sibling (same parent & role) is active or
/// succeeded, preventing repeated historical retries from lingering in Overview's urgent list.
pub const FAILED_TASK_OVERVIEW_VISIBILITY_TABLE: &[FailedTaskOverviewVisibilityRule] = &[
    FailedTaskOverviewVisibilityRule {
        is_failed_or_stopped_unclosed: Some(false),
        has_dead_ancestor: None,
        superseded_by_newer_sibling: None,
        parent_is_actively_handling: None,
        visibility: FailedTaskOverviewVisibility::Hide,
    },
    FailedTaskOverviewVisibilityRule {
        is_failed_or_stopped_unclosed: Some(true),
        has_dead_ancestor: Some(true),
        superseded_by_newer_sibling: None,
        parent_is_actively_handling: None,
        visibility: FailedTaskOverviewVisibility::Hide,
    },
    FailedTaskOverviewVisibilityRule {
        is_failed_or_stopped_unclosed: Some(true),
        has_dead_ancestor: Some(false),
        superseded_by_newer_sibling: Some(true),
        parent_is_actively_handling: None,
        visibility: FailedTaskOverviewVisibility::HideSuperseded,
    },
    FailedTaskOverviewVisibilityRule {
        is_failed_or_stopped_unclosed: Some(true),
        has_dead_ancestor: Some(false),
        superseded_by_newer_sibling: Some(false),
        parent_is_actively_handling: Some(true),
        visibility: FailedTaskOverviewVisibility::ShowWithLiveHandling,
    },
    FailedTaskOverviewVisibilityRule {
        is_failed_or_stopped_unclosed: Some(true),
        has_dead_ancestor: Some(false),
        superseded_by_newer_sibling: Some(false),
        parent_is_actively_handling: Some(false),
        visibility: FailedTaskOverviewVisibility::ShowNeedsInternalRecovery,
    },
];

pub fn evaluate_failed_task_overview_visibility(
    facts: FailedTaskOverviewVisibilityFacts,
) -> Result<FailedTaskOverviewVisibility, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(FAILED_TASK_OVERVIEW_VISIBILITY_TABLE, |r| {
        m(
            r.is_failed_or_stopped_unclosed,
            facts.is_failed_or_stopped_unclosed,
        ) && m(r.has_dead_ancestor, facts.has_dead_ancestor)
            && m(
                r.superseded_by_newer_sibling,
                facts.superseded_by_newer_sibling,
            )
            && m(
                r.parent_is_actively_handling,
                facts.parent_is_actively_handling,
            )
    })
    .map_err(|code| format!("FAILED_TASK_OVERVIEW_VISIBILITY_TABLE conflict: {code}"))?
    .map(|r| r.visibility)
    .ok_or_else(|| "FAILED_TASK_OVERVIEW_VISIBILITY_TABLE non-exhaustive".to_string())
}
