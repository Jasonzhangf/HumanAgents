use std::path::Path;

use serde::{Deserialize, Serialize};

/// Compact, concurrency-safe dispatch chain log event persisted under
/// `<data_root>/logs/dispatch/YYYY-MM-DD.jsonl`.
/// Records WHO dispatched/executed/reviewed/closed WHAT and links every event
/// to its `rootTaskId` so concurrent waves can be reconstructed unambiguously.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchLogEvent {
    pub ts: String,
    pub root_task_id: String,
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    pub actor_agent_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_agent_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_kind: Option<String>,
    pub action: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_receipt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// Appends a single `DispatchLogEvent` line under the shared per-path mutex so
/// high-concurrency waves never interleave bytes on disk.
pub fn append_dispatch_event(data_root: &Path, event: &DispatchLogEvent) {
    let dir = data_root.join("logs").join("dispatch");
    let day = event
        .ts
        .get(0..10)
        .filter(|s| s.len() == 10)
        .unwrap_or("unknown");
    let path = dir.join(format!("{day}.jsonl"));
    if let Err(err) = ha_types::append_jsonl_line(&path, event) {
        eprintln!("[dispatch_log] failed to append {}: {err}", path.display());
    }
}

/// Loads recent dispatch events (newest first), optionally filtered by `root_task_id`.
pub fn load_dispatch_events(
    data_root: &Path,
    root_task_id: Option<&str>,
    limit: usize,
) -> Vec<DispatchLogEvent> {
    let dir = data_root.join("logs").join("dispatch");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
        .collect();
    files.sort();
    files.reverse();

    let cap = limit.clamp(1, 500);
    let mut out = Vec::new();
    for file in files {
        let Ok(raw) = std::fs::read_to_string(&file) else {
            continue;
        };
        for line in raw.lines().rev() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(ev) = serde_json::from_str::<DispatchLogEvent>(trimmed) {
                if let Some(root) = root_task_id {
                    if ev.root_task_id != root && ev.task_id != root {
                        continue;
                    }
                }
                out.push(ev);
                if out.len() >= cap {
                    return out;
                }
            }
        }
    }
    out
}

