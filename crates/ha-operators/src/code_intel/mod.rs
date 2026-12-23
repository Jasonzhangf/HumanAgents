//! Owns in-process source analysis and optional structured execution logging.
//! The raw and logged execution APIs delegate command handling to the private engine.
//! Reads repository files without depending on runtime orchestration or server transport.
mod engine;

use chrono::Utc;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::Instant;

/// Executes a code-intel subcommand in-process and appends a structured audit log
/// to `<logs_root>/code-intel.jsonl` by default.
pub fn execute_with_logging(
    raw_args: &[String],
    logs_root: Option<&Path>,
    task_id: Option<&str>,
    agent_key: Option<&str>,
) -> Result<String, String> {
    let started = Instant::now();
    let subcmd = raw_args.first().map(String::as_str).unwrap_or("unknown");
    let tool_label = if subcmd == "value-flow" {
        "code.value_flow".to_string()
    } else {
        format!("code.{subcmd}")
    };
    let result = engine::execute_raw(raw_args);
    let duration_ms = started.elapsed().as_millis() as u64;

    if let Some(dir) = logs_root {
        let _ = fs::create_dir_all(dir);
        let record = match &result {
            Ok(out) => serde_json::json!({
                "ts": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "taskId": task_id,
                "agentKey": agent_key,
                "tool": tool_label,
                "subcmd": subcmd,
                "args": raw_args,
                "durationMs": duration_ms,
                "ok": true,
                "outputBytes": out.len(),
            }),
            Err(err) => serde_json::json!({
                "ts": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "taskId": task_id,
                "agentKey": agent_key,
                "tool": tool_label,
                "subcmd": subcmd,
                "args": raw_args,
                "durationMs": duration_ms,
                "ok": false,
                "outputBytes": 0,
                "error": err,
            }),
        };
        if let Ok(line) = serde_json::to_string(&record) {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(dir.join("code-intel.jsonl")) {
                let _ = writeln!(f, "{line}");
            }
        }
    }

    result
}


