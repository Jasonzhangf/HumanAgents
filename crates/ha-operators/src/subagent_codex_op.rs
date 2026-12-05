use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexProviderSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexStreamEvent {
    ThreadStarted {
        thread_id: String,
    },
    TurnStarted,
    ToolActivity {
        kind: String,
        summary: String,
    },
    AssistantMessage {
        text: String,
    },
    TurnCompleted {
        input_tokens: u64,
        output_tokens: u64,
        cached_input_tokens: u64,
    },
    Error {
        message: String,
        retryable: bool,
    },
}

/// Parses `providerId` strings targeting the Codex subscription CLI backend:
/// - `"codex"` / `"codex:default"` / `"codex:oauth"` -> default Codex subscription
/// - `"codex:gcm"` -> `--profile gcm`
/// - `"codex:model=gpt-5.4"` -> `--model gpt-5.4`
/// - `"codex:gcm/gpt-5.4"` -> `--profile gcm --model gpt-5.4`
pub fn parse_codex_provider_spec(provider_id: Option<&str>) -> Option<CodexProviderSpec> {
    let raw = provider_id?.trim();
    if raw.eq_ignore_ascii_case("codex") {
        return Some(CodexProviderSpec {
            profile: None,
            model: None,
        });
    }
    let rest = raw
        .strip_prefix("codex:")
        .or_else(|| raw.strip_prefix("CODEX:"))?
        .trim();
    if rest.is_empty()
        || rest.eq_ignore_ascii_case("default")
        || rest.eq_ignore_ascii_case("oauth")
    {
        return Some(CodexProviderSpec {
            profile: None,
            model: None,
        });
    }
    if let Some(model) = rest.strip_prefix("model=") {
        let m = model.trim();
        return Some(CodexProviderSpec {
            profile: None,
            model: if m.is_empty() { None } else { Some(m.to_string()) },
        });
    }
    if let Some((prof, model)) = rest.split_once('/') {
        let p = prof.trim();
        let m = model.trim();
        return Some(CodexProviderSpec {
            profile: if p.is_empty() || p.eq_ignore_ascii_case("default") || p.eq_ignore_ascii_case("oauth") {
                None
            } else {
                Some(p.to_string())
            },
            model: if m.is_empty() { None } else { Some(m.to_string()) },
        });
    }
    Some(CodexProviderSpec {
        profile: Some(rest.to_string()),
        model: None,
    })
}

pub fn is_codex_provider(provider_id: Option<&str>) -> bool {
    parse_codex_provider_spec(provider_id).is_some()
}

/// Builds deterministic `codex exec` CLI arguments for a HumanAgent subagent task.
/// Prompt is always passed via stdin (`-`) to avoid argv length or quoting issues.
pub fn build_codex_exec_args(
    spec: &CodexProviderSpec,
    cwd: &Path,
    readonly: bool,
) -> Vec<String> {
    let mut args = vec![
        "exec".to_string(),
        "--json".to_string(),
        "--skip-git-repo-check".to_string(),
        "-C".to_string(),
        cwd.display().to_string(),
        "--sandbox".to_string(),
        if readonly {
            "read-only".to_string()
        } else {
            "workspace-write".to_string()
        },
    ];
    if let Some(ref prof) = spec.profile {
        args.push("--profile".to_string());
        args.push(prof.clone());
    }
    if let Some(ref model) = spec.model {
        args.push("--model".to_string());
        args.push(model.clone());
    }
    args.push("-".to_string());
    args
}

fn classify_codex_error_retryable(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("unauthorized")
        || lower.contains("not logged in")
        || lower.contains("login")
        || lower.contains("invalid_api_key")
        || lower.contains("quota")
        || lower.contains("insufficient_quota")
        || lower.contains("usage limit")
        || lower.contains("model_not_found")
        || lower.contains("invalid model")
    {
        return false;
    }
    lower.contains("timeout")
        || lower.contains("429")
        || lower.contains("502")
        || lower.contains("503")
        || lower.contains("connection")
        || lower.contains("temporarily")
}

/// Parses a single JSONL line emitted by `codex exec --json`.
pub fn parse_codex_jsonl_line(line: &str) -> Option<CodexStreamEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() || !trimmed.starts_with('{') {
        return None;
    }
    let v: Value = serde_json::from_str(trimmed).ok()?;
    let ev_type = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
    match ev_type {
        "thread.started" => {
            let tid = v
                .get("thread_id")
                .or_else(|| v.get("threadId"))
                .and_then(|x| x.as_str())?
                .to_string();
            Some(CodexStreamEvent::ThreadStarted { thread_id: tid })
        }
        "turn.started" => Some(CodexStreamEvent::TurnStarted),
        "turn.completed" => {
            let usage = v.get("usage");
            let input_tokens = usage
                .and_then(|u| u.get("input_tokens"))
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            let output_tokens = usage
                .and_then(|u| u.get("output_tokens"))
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            let cached_input_tokens = usage
                .and_then(|u| u.get("cached_input_tokens"))
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            Some(CodexStreamEvent::TurnCompleted {
                input_tokens,
                output_tokens,
                cached_input_tokens,
            })
        }
        "turn.failed" | "error" => {
            let msg = v
                .get("error")
                .and_then(|e| e.get("message").and_then(|m| m.as_str()).or_else(|| e.as_str()))
                .or_else(|| v.get("message").and_then(|m| m.as_str()))
                .unwrap_or("codex execution failed")
                .to_string();
            let retryable = classify_codex_error_retryable(&msg);
            Some(CodexStreamEvent::Error {
                message: msg,
                retryable,
            })
        }
        "item.started" | "item.completed" => {
            let item = v.get("item")?;
            let item_type = item.get("type").and_then(|x| x.as_str()).unwrap_or("");
            match item_type {
                "agent_message" | "message" => {
                    let text = item
                        .get("text")
                        .and_then(|x| x.as_str())
                        .map(ToString::to_string)
                        .or_else(|| {
                            item.get("content")
                                .and_then(|c| c.as_array())
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                })
                        })
                        .unwrap_or_default();
                    if text.trim().is_empty() {
                        None
                    } else {
                        Some(CodexStreamEvent::AssistantMessage { text })
                    }
                }
                "command_execution" => {
                    let cmd = item
                        .get("command")
                        .and_then(|x| x.as_str())
                        .unwrap_or("shell");
                    let status = item.get("status").and_then(|x| x.as_str()).unwrap_or("");
                    let summary = if status.is_empty() {
                        format!("执行命令：{cmd}")
                    } else {
                        format!("执行命令（{status}）：{cmd}")
                    };
                    Some(CodexStreamEvent::ToolActivity {
                        kind: "command_execution".into(),
                        summary,
                    })
                }
                "file_change" => {
                    let changes_cnt = item
                        .get("changes")
                        .and_then(|x| x.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0);
                    Some(CodexStreamEvent::ToolActivity {
                        kind: "file_change".into(),
                        summary: format!("修改文件（{changes_cnt} 处变更）"),
                    })
                }
                "mcp_tool_call" => {
                    let tool = item.get("tool").and_then(|x| x.as_str()).unwrap_or("mcp");
                    Some(CodexStreamEvent::ToolActivity {
                        kind: "mcp_tool_call".into(),
                        summary: format!("调用工具：{tool}"),
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_provider_specs_and_builds_args() {
        assert_eq!(
            parse_codex_provider_spec(Some("codex")),
            Some(CodexProviderSpec {
                profile: None,
                model: None,
            })
        );
        assert_eq!(
            parse_codex_provider_spec(Some("codex:gcm")),
            Some(CodexProviderSpec {
                profile: Some("gcm".into()),
                model: None,
            })
        );
        assert_eq!(
            parse_codex_provider_spec(Some("codex:gcm/gpt-5.4")),
            Some(CodexProviderSpec {
                profile: Some("gcm".into()),
                model: Some("gpt-5.4".into()),
            })
        );
        assert_eq!(parse_codex_provider_spec(Some("rcc")), None);

        let args = build_codex_exec_args(
            &CodexProviderSpec {
                profile: Some("gcm".into()),
                model: None,
            },
            Path::new("/tmp/ws"),
            true,
        );
        assert!(args.contains(&"--json".to_string()));
        assert!(args.contains(&"read-only".to_string()));
        assert!(args.contains(&"--profile".to_string()));
        assert!(args.contains(&"gcm".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("-"));
    }

    #[test]
    fn parses_codex_jsonl_stream_events() {
        assert_eq!(
            parse_codex_jsonl_line(r#"{"type":"thread.started","thread_id":"thr_123"}"#),
            Some(CodexStreamEvent::ThreadStarted {
                thread_id: "thr_123".into()
            })
        );
        assert_eq!(
            parse_codex_jsonl_line(
                r#"{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"All checks passed."}}"#
            ),
            Some(CodexStreamEvent::AssistantMessage {
                text: "All checks passed.".into()
            })
        );
        assert_eq!(
            parse_codex_jsonl_line(
                r#"{"type":"turn.completed","usage":{"input_tokens":120,"cached_input_tokens":40,"output_tokens":35}}"#
            ),
            Some(CodexStreamEvent::TurnCompleted {
                input_tokens: 120,
                output_tokens: 35,
                cached_input_tokens: 40,
            })
        );
        assert_eq!(
            parse_codex_jsonl_line(
                r#"{"type":"error","message":"insufficient_quota: usage limit reached"}"#
            ),
            Some(CodexStreamEvent::Error {
                message: "insufficient_quota: usage limit reached".into(),
                retryable: false,
            })
        );
    }
}
