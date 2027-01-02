//! AGY CLI binary discovery, flag builders, model listing, and prompt composition.
//!
//! Aligned with legacy `crates/ha-plugins/src/agy_backend/cli_args.rs` and
//! `crates/ha-operators/src/subjects/s5_turn_settlement/stream_fold_op.rs`.

use plugin_common::{opt_str, run_cli_capture, RpcServiceError};
use serde_json::Value;
use std::path::PathBuf;

pub const AGY_READONLY_SETTINGS_JSON: &str = r#"{"permissions":{"allow":["read_file(*)","command(git status)","command(git log)","command(git diff)","command(git show)","command(git rev-parse)","command(ls)","command(find)","command(rg)","command(grep)","command(cat)","command(head)","command(tail)","command(wc)","command(pwd)"],"deny":["write_file(*)","edit_file(*)"]}}"#;

pub const AGY_EMBEDDED_EFFORT_SUFFIXES: &[&str] =
    &["-minimal", "-low", "-medium", "-high", "-max"];

pub fn agy_model_has_embedded_effort(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    AGY_EMBEDDED_EFFORT_SUFFIXES
        .iter()
        .any(|suf| lower.ends_with(suf))
}

pub fn resolve_agy_binary() -> Result<PathBuf, String> {
    for env_key in ["HA_AGY_BIN", "HUMANAGENT_AGY_BIN"] {
        if let Ok(explicit) = std::env::var(env_key) {
            let p = PathBuf::from(explicit.trim());
            if !explicit.trim().is_empty() && p.is_file() {
                return Ok(p);
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let local = PathBuf::from(home).join(".local").join("bin").join("agy");
        if local.is_file() {
            return Ok(local);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("agy");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    for fixed in ["/opt/homebrew/bin/agy", "/usr/local/bin/agy"] {
        let p = PathBuf::from(fixed);
        if p.is_file() {
            return Ok(p);
        }
    }
    Err("agy CLI binary not found (checked HA_AGY_BIN, HUMANAGENT_AGY_BIN, ~/.local/bin/agy, PATH)".to_string())
}

pub fn build_agy_turn_args(
    model: &str,
    effort: Option<&str>,
    is_readonly: bool,
    is_turbo: bool,
    prompt_mode: &str,
    resume_conversation_id: Option<&str>,
) -> Vec<String> {
    let mut args = vec!["--model".to_string(), model.to_string()];
    if !agy_model_has_embedded_effort(model) {
        if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty()) {
            args.push("--effort".to_string());
            args.push(eff.to_string());
        }
    }
    if let Some(cid) = resume_conversation_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--conversation".to_string());
        args.push(cid.to_string());
    }
    let perm_flags: &[&str] = if is_readonly {
        &["--mode", "accept-edits", "--settings", AGY_READONLY_SETTINGS_JSON]
    } else if is_turbo {
        &["--mode", "auto", "--dangerously-skip-permissions"]
    } else {
        &["--mode", "accept-edits"]
    };
    args.extend(perm_flags.iter().map(|f| (*f).to_string()));
    if prompt_mode != "native" {
        args.push("--disable-slash-commands".to_string());
    }
    args.extend(
        [
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--print-timeout",
            "0",
            "--print=",
        ]
        .into_iter()
        .map(ToString::to_string),
    );
    args
}

pub fn build_agy_single_turn_args(
    model: &str,
    effort: Option<&str>,
    timeout_secs: u64,
) -> Vec<String> {
    let mut args = vec!["--model".to_string(), model.to_string()];
    if !agy_model_has_embedded_effort(model) {
        if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty()) {
            args.push("--effort".to_string());
            args.push(eff.to_string());
        }
    }
    let timeout_arg = format!("{}s", timeout_secs.max(1));
    args.extend(
        [
            "--mode",
            "accept-edits",
            "--settings",
            AGY_READONLY_SETTINGS_JSON,
            "--disable-slash-commands",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--print-timeout",
            timeout_arg.as_str(),
            "--print=",
        ]
        .into_iter()
        .map(ToString::to_string),
    );
    args
}

// @table:protocols object=AgyRoleTag module=plugin_agy dir=out
const AGY_ROLE_TAG_TABLE: &[(&str, &str)] = &[
    ("system", "[System]"),
    ("assistant", "[Assistant]"),
    ("tool", "[Tool Result]"),
];

pub fn compose_agy_prompt(params: &Value) -> String {
    if let Some(prompt) = opt_str(params, "prompt") {
        return prompt.to_string();
    }
    let Some(messages) = params.get("messages").and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for msg in messages {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
        let content = msg.get("content").and_then(Value::as_str).unwrap_or("").trim();
        if content.is_empty() {
            continue;
        }
        let tag = plugin_common::find_rule(AGY_ROLE_TAG_TABLE, |(r, _)| *r == role)
            .ok()
            .flatten()
            .map(|(_, t)| *t)
            .unwrap_or("[User]");
        parts.push(format!("{tag}\n{content}"));
    }
    parts.join("\n\n")
}

pub async fn list_agy_models(timeout_ms: u64) -> Result<Vec<String>, RpcServiceError> {
    let bin = resolve_agy_binary().map_err(RpcServiceError::internal)?;
    let (ok, code, stdout, stderr) = run_cli_capture(&bin, &["models"], timeout_ms).await?;
    if !ok {
        return Err(RpcServiceError::internal(format!(
            "agy models exited {code}: {stderr}"
        )));
    }
    let mut models = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("Fetching")
            || trimmed.starts_with("Available")
            || trimmed.starts_with("MODEL")
        {
            continue;
        }
        if let Some(id) = trimmed.split_whitespace().next() {
            let clean = id.trim();
            if !clean.is_empty()
                && clean
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && !models.iter().any(|m| m == clean)
            {
                models.push(clean.to_string());
            }
        }
    }
    if models.is_empty() {
        return Err(RpcServiceError::internal("agy models returned empty catalog"));
    }
    Ok(models)
}
