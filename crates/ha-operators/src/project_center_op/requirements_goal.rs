use super::*;

// ---------------------------------------------------------------------------
// 7. Project Requirements Goal Probing Priority Tables & Pure Parsers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequirementsDocFormat {
    AppSdkJson,
    MarkdownHeading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequirementsDocCandidateRow {
    pub priority: u8,
    pub rel_path: &'static str,
    pub format: RequirementsDocFormat,
}

// @table:decisions object=RequirementsDocCandidate module=project_center_op
pub const REQUIREMENTS_DOC_CANDIDATE_TABLE: &[RequirementsDocCandidateRow] = &[
    RequirementsDocCandidateRow {
        priority: 1,
        rel_path: ".appsdk/requirements.json",
        format: RequirementsDocFormat::AppSdkJson,
    },
    RequirementsDocCandidateRow {
        priority: 2,
        rel_path: "docs/requirements.md",
        format: RequirementsDocFormat::MarkdownHeading,
    },
    RequirementsDocCandidateRow {
        priority: 3,
        rel_path: "REQUIREMENTS.md",
        format: RequirementsDocFormat::MarkdownHeading,
    },
];

pub fn requirements_doc_candidate_count() -> u8 {
    REQUIREMENTS_DOC_CANDIDATE_TABLE.len() as u8
}

pub fn requirements_doc_candidate(priority: u8) -> Option<&'static RequirementsDocCandidateRow> {
    appsdk_table_engine::find_rule(REQUIREMENTS_DOC_CANDIDATE_TABLE, |r| {
        r.priority == priority
    })
    .expect("REQUIREMENTS_DOC_CANDIDATE_TABLE must have unique priorities")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequirementsJsonExtractorKind {
    RootField(&'static str),
    FirstRequirementField(&'static str),
    ActiveChangeResultFirstLine,
    ActiveChangeResultField(&'static str),
    LatestChangeRequestProjectId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequirementsGoalJsonFieldRow {
    pub priority: u8,
    pub extractor: RequirementsJsonExtractorKind,
}

// @table:decisions object=RequirementsGoalJsonField module=project_center_op
pub const REQUIREMENTS_GOAL_JSON_FIELD_PRIORITY_TABLE: &[RequirementsGoalJsonFieldRow] = &[
    RequirementsGoalJsonFieldRow {
        priority: 1,
        extractor: RequirementsJsonExtractorKind::RootField("title"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 2,
        extractor: RequirementsJsonExtractorKind::RootField("goal"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 3,
        extractor: RequirementsJsonExtractorKind::RootField("name"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 4,
        extractor: RequirementsJsonExtractorKind::FirstRequirementField("title"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 5,
        extractor: RequirementsJsonExtractorKind::FirstRequirementField("summary"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 6,
        extractor: RequirementsJsonExtractorKind::FirstRequirementField("id"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 7,
        extractor: RequirementsJsonExtractorKind::ActiveChangeResultFirstLine,
    },
    RequirementsGoalJsonFieldRow {
        priority: 8,
        extractor: RequirementsJsonExtractorKind::ActiveChangeResultField("requirement_id"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 9,
        extractor: RequirementsJsonExtractorKind::LatestChangeRequestProjectId,
    },
    RequirementsGoalJsonFieldRow {
        priority: 10,
        extractor: RequirementsJsonExtractorKind::RootField("project_id"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 11,
        extractor: RequirementsJsonExtractorKind::RootField("projectId"),
    },
];

fn non_empty_trimmed(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn eval_json_goal_extractor(val: &Value, kind: RequirementsJsonExtractorKind) -> Option<String> {
    match kind {
        RequirementsJsonExtractorKind::RootField(key) => non_empty_trimmed(val.get(key)),
        RequirementsJsonExtractorKind::FirstRequirementField(key) => val
            .get("requirements")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|item| non_empty_trimmed(item.get(key))),
        RequirementsJsonExtractorKind::ActiveChangeResultFirstLine => val
            .get("changes")
            .and_then(Value::as_array)
            .and_then(|changes| {
                changes
                    .iter()
                    .rev()
                    .filter_map(|chg| chg.get("result"))
                    .find(|res| {
                        res.get("status")
                            .and_then(Value::as_str)
                            .map(|s| s.eq_ignore_ascii_case("active"))
                            .unwrap_or(false)
                    })
                    .and_then(|res| res.get("text").and_then(Value::as_str))
                    .and_then(|txt| {
                        txt.lines()
                            .map(str::trim)
                            .find(|l| !l.is_empty())
                            .map(|l| l.chars().take(120).collect::<String>())
                    })
            }),
        RequirementsJsonExtractorKind::ActiveChangeResultField(key) => val
            .get("changes")
            .and_then(Value::as_array)
            .and_then(|changes| {
                changes
                    .iter()
                    .rev()
                    .filter_map(|chg| chg.get("result"))
                    .find(|res| {
                        res.get("status")
                            .and_then(Value::as_str)
                            .map(|s| s.eq_ignore_ascii_case("active"))
                            .unwrap_or(false)
                    })
                    .and_then(|res| non_empty_trimmed(res.get(key)))
            }),
        RequirementsJsonExtractorKind::LatestChangeRequestProjectId => val
            .get("changes")
            .and_then(Value::as_array)
            .and_then(|changes| {
                changes
                    .iter()
                    .rev()
                    .filter_map(|chg| {
                        chg.get("request")
                            .and_then(|req| req.get("project_id"))
                            .and_then(Value::as_str)
                    })
                    .map(str::trim)
                    .find(|s| !s.is_empty())
                    .map(ToString::to_string)
            }),
    }
}

pub(crate) fn extract_requirements_goal_from_json(raw: &str) -> Option<String> {
    let val = serde_json::from_str::<Value>(raw).ok()?;
    for priority in 1..=REQUIREMENTS_GOAL_JSON_FIELD_PRIORITY_TABLE.len() as u8 {
        if let Some(row) = appsdk_table_engine::find_rule(
            REQUIREMENTS_GOAL_JSON_FIELD_PRIORITY_TABLE,
            |r| r.priority == priority,
        )
        .expect("REQUIREMENTS_GOAL_JSON_FIELD_PRIORITY_TABLE must have unique priorities")
        {
            if let Some(found) = eval_json_goal_extractor(&val, row.extractor) {
                return Some(found);
            }
        }
    }
    None
}

pub(crate) fn extract_requirements_goal_from_markdown(raw: &str) -> Option<String> {
    raw.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.trim_start_matches('#').trim())
        .filter(|s| !s.is_empty())
        .map(|heading| heading.chars().take(120).collect())
}

pub fn extract_requirements_goal_from_doc(
    format: RequirementsDocFormat,
    raw: &str,
) -> Option<String> {
    match format {
        RequirementsDocFormat::AppSdkJson => extract_requirements_goal_from_json(raw),
        RequirementsDocFormat::MarkdownHeading => extract_requirements_goal_from_markdown(raw),
    }
}
