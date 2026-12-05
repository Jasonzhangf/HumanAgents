use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExplicitIntakeDecision {
    Answer {
        answer: String,
    },
    RouteProject {
        #[serde(rename = "projectId")]
        project_id: String,
        directive: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    RouteTask {
        #[serde(rename = "taskId")]
        task_id: String,
        action: String, // "steer" | "append" | "revive"
        directive: String,
    },
    Dispatch {
        title: String,
        directive: String,
        #[serde(default, rename = "targetAgentKey", skip_serializing_if = "Option::is_none")]
        target_agent_key: Option<String>,
    },
    Relay {
        question: String,
    },
}

fn looks_like_pseudo_tool_call(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("<tool_call>")
        || lower.contains("<function_call>")
        || lower.contains("file.read(")
        || lower.contains("code.search(")
        || lower.contains("code.query(")
        || lower.contains("scope.status(")
        || lower.contains("shell(")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeParseResult {
    pub decision: ExplicitIntakeDecision,
    pub session_title: Option<String>,
}

/// Derives a clean default workspace display name from its local directory path (`cwd`).
pub fn default_workspace_name_from_cwd(cwd: &str) -> String {
    let trimmed = cwd.trim().trim_end_matches(['/', '\\']);
    std::path::Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| "workspace".to_string())
}

/// Pure operator that normalizes a concise auto-generated project title from
/// an explicit model `sessionTitle`, a checkpoint title/summary, or the user request.
pub fn derive_auto_project_name(
    preferred_title: Option<&str>,
    checkpoint_title: Option<&str>,
    fallback_input: &str,
) -> Option<String> {
    let pick = |raw: &str| -> Option<String> {
        let cleaned: String = raw
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .trim_start_matches(|c: char| matches!(c, '#' | '-' | '*' | '>' | '`' | ' '))
            .trim_end_matches(|c: char| matches!(c, '`' | ' ' | '。' | '.' | '!' | '！' | '?' | '？'))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if cleaned.is_empty() || cleaned == "新项目" || cleaned == "已完成" {
            return None;
        }
        let max_chars = 18usize;
        let truncated: String = cleaned.chars().take(max_chars).collect();
        if cleaned.chars().count() > max_chars {
            Some(format!("{truncated}…"))
        } else {
            Some(truncated)
        }
    };
    preferred_title
        .and_then(pick)
        .or_else(|| checkpoint_title.and_then(pick))
        .or_else(|| pick(fallback_input))
}

/// Parses structured JSON intake output AND extracts optional `sessionTitle` / `projectTitle`.
pub fn parse_intake_result(raw: &str, fallback_text: &str) -> IntakeParseResult {
    let trimmed = raw.trim();
    let candidate = if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        &trimmed[start..=end]
    } else {
        trimmed
    };
    let session_title = serde_json::from_str::<Value>(candidate)
        .ok()
        .and_then(|v| {
            v.get("sessionTitle")
                .or_else(|| v.get("projectTitle"))
                .and_then(|s| s.as_str())
                .map(ToString::to_string)
        });
    let decision = parse_intake_decision(raw, fallback_text);
    IntakeParseResult {
        decision,
        session_title,
    }
}

/// Parses structured JSON intake output from the Explicit/CEO model, tolerating fenced code blocks
/// and falling back safely to `dispatch` if malformed or containing hallucinated pseudo tool calls.
pub fn parse_intake_decision(raw: &str, fallback_text: &str) -> ExplicitIntakeDecision {
    let trimmed = raw.trim();
    let candidate = if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        &trimmed[start..=end]
    } else {
        trimmed
    };
    if let Ok(parsed) = serde_json::from_str::<ExplicitIntakeDecision>(candidate) {
        if let ExplicitIntakeDecision::Answer { ref answer } = parsed {
            if looks_like_pseudo_tool_call(answer) {
                return ExplicitIntakeDecision::Dispatch {
                    title: fallback_text.chars().take(60).collect(),
                    directive: fallback_text.to_string(),
                    target_agent_key: None,
                };
            }
        }
        return parsed;
    }
    if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(candidate) {
        if let Some(ans) = obj.get("answer").and_then(|v| v.as_str()) {
            if !looks_like_pseudo_tool_call(ans) {
                return ExplicitIntakeDecision::Answer { answer: ans.to_string() };
            }
        }
    }
    ExplicitIntakeDecision::Dispatch {
        title: fallback_text.chars().take(60).collect(),
        directive: fallback_text.to_string(),
        target_agent_key: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steer_route_task_and_fenced_json() {
        let raw = "```json\n{\"kind\":\"route_task\",\"taskId\":\"task-123\",\"action\":\"steer\",\"directive\":\"审计算子化进度\"}\n```";
        let dec = parse_intake_decision(raw, "fallback");
        assert_eq!(
            dec,
            ExplicitIntakeDecision::RouteTask {
                task_id: "task-123".into(),
                action: "steer".into(),
                directive: "审计算子化进度".into(),
            }
        );
    }

    #[test]
    fn extracts_session_title_and_derives_cwd_workspace_name() {
        assert_eq!(
            default_workspace_name_from_cwd("/Users/fanzhang/code/humanagent/"),
            "humanagent"
        );
        let parsed = parse_intake_result(
            r#"{"kind":"answer","answer":"ok","sessionTitle":"修复工作区弹窗与自动命名"}"#,
            "fallback",
        );
        assert_eq!(parsed.session_title.as_deref(), Some("修复工作区弹窗与自动命名"));
        assert_eq!(
            derive_auto_project_name(parsed.session_title.as_deref(), None, "fallback").as_deref(),
            Some("修复工作区弹窗与自动命名")
        );
    }
}
