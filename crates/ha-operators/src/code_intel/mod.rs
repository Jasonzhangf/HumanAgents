//! Owns source intelligence (`code.*` tools) and their structured execution log.
//! `code.*` runs through the nn-code CLI subprocess (`nncode`); the legacy in-process
//! engine is retained for reference but is no longer the default backend.
//! Reads repository files without depending on runtime orchestration or server transport.
mod engine;
pub use engine::*;
pub mod nncode;

use chrono::Utc;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::Instant;

/// Executes a code-intel subcommand through the nn-code CLI and appends a structured
/// audit record to `<logs_root>/code-intel.jsonl` by default.
///
/// The record keeps the legacy keys (`ts`, `taskId`, `agentKey`, `tool`, `subcmd`,
/// `args`, `durationMs`, `ok`, `outputBytes`) and adds `status`, `verifiedCount`, `chars`.
pub fn execute_with_logging(
    raw_args: &[String],
    logs_root: Option<&Path>,
    task_id: Option<&str>,
    agent_key: Option<&str>,
) -> Result<String, String> {
    execute_with_logging_sandboxed(raw_args, logs_root, task_id, agent_key, None)
}

pub fn execute_with_logging_sandboxed(
    raw_args: &[String],
    logs_root: Option<&Path>,
    task_id: Option<&str>,
    agent_key: Option<&str>,
    seatbelt_profile: Option<&str>,
) -> Result<String, String> {
    let started = Instant::now();
    let subcmd = raw_args.first().map(String::as_str).unwrap_or("unknown");
    let tool_label = if subcmd == "value-flow" {
        "code.value_flow".to_string()
    } else {
        format!("code.{subcmd}")
    };
    let outcome = nncode::execute_with_seatbelt(raw_args, task_id, seatbelt_profile);
    let duration_ms = started.elapsed().as_millis() as u64;
    let chars = outcome
        .result
        .as_ref()
        .map(|s| s.chars().count())
        .unwrap_or(0);

    if let Some(dir) = logs_root {
        if let Err(err) = fs::create_dir_all(dir) {
            eprintln!("[code-intel] create_dir_all {} failed: {err}", dir.display());
        }
        let mut record = serde_json::json!({
            "ts": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "taskId": task_id,
            "agentKey": agent_key,
            "tool": tool_label,
            "subcmd": subcmd,
            "args": raw_args,
            "durationMs": duration_ms,
            "ok": outcome.ok,
            "status": outcome.status,
            "verifiedCount": outcome.verified_count,
            "chars": chars,
            "outputBytes": outcome.result.as_ref().map(|s| s.len()).unwrap_or(0),
        });
        if let Err(err) = &outcome.result {
            record["error"] = serde_json::json!(err);
        }
        if let Ok(line) = serde_json::to_string(&record) {
            if let Ok(mut f) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("code-intel.jsonl"))
            {
                if let Err(err) = writeln!(f, "{line}") {
                    eprintln!("[code-intel] append log line failed: {err}");
                }
            }
        }
    }

    outcome.result
}
