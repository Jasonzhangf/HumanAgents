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
}
