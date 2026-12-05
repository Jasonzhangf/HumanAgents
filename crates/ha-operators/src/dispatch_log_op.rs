use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

static DISPATCH_LOG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn dispatch_log_lock() -> &'static Mutex<()> {
    DISPATCH_LOG_LOCK.get_or_init(|| Mutex::new(()))
}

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

/// Appends a single `DispatchLogEvent` line under a process-wide mutex so
/// high-concurrency waves never interleave bytes on disk.
pub fn append_dispatch_event(data_root: &Path, event: &DispatchLogEvent) {
    let dir = data_root.join("logs").join("dispatch");
    let day = event
        .ts
        .get(0..10)
        .filter(|s| s.len() == 10)
        .unwrap_or("unknown");
    let path = dir.join(format!("{day}.jsonl"));
    let Ok(line) = serde_json::to_string(event) else {
        return;
    };
    let _guard = dispatch_log_lock().lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_dispatch_writes_stay_valid_jsonl_and_filter_by_root() {
        let tmp = std::env::temp_dir().join(format!(
            "ha-dispatch-log-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let mut handles = Vec::new();
        for i in 0..8 {
            let root_dir = tmp.clone();
            handles.push(std::thread::spawn(move || {
                let ev = DispatchLogEvent {
                    ts: format!("2026-12-05T12:00:0{i}Z"),
                    root_task_id: if i % 2 == 0 {
                        "task-root-a".into()
                    } else {
                        "task-root-b".into()
                    },
                    task_id: format!("task-child-{i}"),
                    parent_task_id: Some("task-root-a".into()),
                    ticket_id: None,
                    actor_agent_key: "proj:implicit".into(),
                    target_agent_key: Some("proj:implicit".into()),
                    subagent_role: Some("worker".into()),
                    task_kind: Some("coding".into()),
                    action: "task.create".into(),
                    status: "queued".into(),
                    review_receipt_id: None,
                    summary: Some(format!("worker {i}")),
                };
                append_dispatch_event(&root_dir, &ev);
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let all = load_dispatch_events(&tmp, None, 50);
        assert_eq!(all.len(), 8);
        let root_a = load_dispatch_events(&tmp, Some("task-root-a"), 50);
        assert_eq!(root_a.len(), 4);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
