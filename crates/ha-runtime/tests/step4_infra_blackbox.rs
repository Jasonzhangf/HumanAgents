use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::compactor::compact_data_root;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ha-{tag}-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn runtime(root: &Root) -> Arc<KernelRuntime> {
    KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            model: Some("fixture".into()),
            ..Default::default()
        })),
        true,
    )
}

#[test]
fn sse_typed_broadcast_and_replay_resume() {
    let root = Root::new("step4-sse");
    let rt = runtime(&root);
    let mut rx = rt.subscribe_events();
    rt.broadcast_update_typed(
        "task.updated",
        ha_types::EventScope::from_project_agent(Some("proj-a"), Some("agent-a")),
        &json!({"taskId": "t-1", "n": 1}),
    );
    rt.broadcast_update("task.updated", json!({"taskId": "t-2", "projectId": "proj-b"}));
    let f1 = rx.try_recv().expect("first frame");
    let f2 = rx.try_recv().expect("second frame");
    assert_eq!(f1.seq + 1, f2.seq);
    let v1: Value = serde_json::from_slice(&f1.json_bytes).unwrap();
    assert_eq!(v1["kind"], json!("task.updated"));
    assert_eq!(v1["data"]["taskId"], json!("t-1"));
    assert_eq!(f1.project_id.as_deref(), Some("proj-a"));
    assert_eq!(f2.project_id.as_deref(), Some("proj-b"));
    let resume = rt.resume_sse_frames(Some(f1.seq));
    assert!(resume.gap.is_none());
    let replayed: Vec<u64> = resume.replay.iter().map(|f| f.seq).collect();
    assert_eq!(replayed, vec![f2.seq]);
    assert_eq!(resume.latest_seq, f2.seq);
    let full = rt.resume_sse_frames(None);
    assert!(full.replay.is_empty());
    assert_eq!(full.latest_seq, f2.seq);
}

#[test]
fn task_projection_bytes_cache_hits_and_invalidates_on_live_stats() {
    let root = Root::new("step4-cache");
    let rt = runtime(&root);
    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "cache".into(),
                directive: "cache task".into(),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let (tasks, _, _) = rt.list_tasks_sliced(None, None, 0, Some(10));
    let mut projected = tasks
        .into_iter()
        .find(|t| t.snapshot.task_id == created.snapshot.task_id)
        .expect("projected task");
    let b1 = rt.compact_task_projection_json_bytes(projected.clone());
    let b2 = rt.compact_task_projection_json_bytes(projected.clone());
    assert_eq!(b1.as_ptr(), b2.as_ptr(), "unchanged task must reuse cached Bytes allocation");
    let parsed: Value = serde_json::from_slice(&b1).unwrap();
    assert_eq!(parsed["taskId"], json!(created.snapshot.task_id));

    projected.live_stats.tool_calls = projected.live_stats.tool_calls.saturating_add(1);
    let b3 = rt.compact_task_projection_json_bytes(projected.clone());
    assert_ne!(b3.as_ptr(), b1.as_ptr(), "live stats epoch change must invalidate cache");
    let parsed3: Value = serde_json::from_slice(&b3).unwrap();
    assert_eq!(parsed3["liveStats"]["toolCalls"], json!(projected.live_stats.tool_calls));

    projected.snapshot.updated_at = "2030-01-01T00:00:00Z".into();
    let b4 = rt.compact_task_projection_json_bytes(projected);
    assert_ne!(b4.as_ptr(), b3.as_ptr(), "snapshot version change must invalidate cache");
}

#[test]
fn compactor_folds_ledgers_packs_tasks_rotates_and_reclaims() {
    let root = Root::new("step4-compact");
    let old_ts = "2020-01-15T00:00:00Z";
    let recent_ts = chrono::Utc::now().to_rfc3339();

    let ticket_line = |id: &str, status: &str, ts: &str, seq: u64| {
        json!({
            "seq": seq,
            "ts": ts,
            "kind": "ticket.created",
            "data": {
                "ticketId": id,
                "projectId": "proj-1",
                "kind": "bug",
                "title": id,
                "description": "desc",
                "status": status,
                "assigneeAgentKey": "proj-1:implicit",
                "fromAgentKey": "proj-1:explicit",
                "createdAt": ts,
                "updatedAt": ts,
            }
        })
        .to_string()
    };
    fs::write(
        root.0.join("tickets.jsonl"),
        format!(
            "{}\n{}\n{}\n",
            ticket_line("T-old", "resolved", old_ts, 1),
            ticket_line("T-open", "open", &recent_ts, 2),
            ticket_line("T-recent", "resolved", &recent_ts, 3),
        ),
    )
    .unwrap();

    let bug_line = |id: &str, status: &str, ts: &str, seq: u64| {
        json!({
            "seq": seq,
            "ts": ts,
            "kind": "bug.created",
            "data": {
                "bugId": id,
                "projectId": "proj-1",
                "kind": "bug",
                "title": id,
                "description": "desc",
                "status": status,
                "createdAt": ts,
                "updatedAt": ts,
            }
        })
        .to_string()
    };
    fs::write(
        root.0.join("bugs.jsonl"),
        format!(
            "{}\n{}\n",
            bug_line("BUG-old", "closed", old_ts, 1),
            bug_line("BUG-open", "open", &recent_ts, 2),
        ),
    )
    .unwrap();

    fs::create_dir_all(root.0.join("stats")).unwrap();
    fs::write(
        root.0.join("stats/usage.jsonl"),
        format!("{}\n{}\n", json!({"ts": old_ts, "tokens": 1}), json!({"ts": recent_ts, "tokens": 2})),
    )
    .unwrap();

    fs::create_dir_all(root.0.join("tasks/task-old")).unwrap();
    let store = ha_store::JsonlStore::new(&root.0);
    let mut created = BTreeMap::new();
    created.insert("title".into(), json!("old task"));
    created.insert("directive".into(), json!("old task directive"));
    created.insert("projectId".into(), json!("proj-1"));
    store.append(&store.journal_path("task-old"), "task.created", created).unwrap();
    let mut closed = BTreeMap::new();
    closed.insert("outcome".into(), json!("succeeded"));
    closed.insert("summary".into(), json!("done"));
    store.append(&store.journal_path("task-old"), "task.closed", closed).unwrap();
    let jpath = store.journal_path("task-old");
    let rewritten: Vec<String> = fs::read_to_string(&jpath)
        .unwrap()
        .lines()
        .map(|line| {
            let mut v: Value = serde_json::from_str(line).unwrap();
            v["ts"] = json!(old_ts);
            v.to_string()
        })
        .collect();
    fs::write(&jpath, format!("{}\n", rewritten.join("\n"))).unwrap();

    for day in ["2020-01-01", "2020-01-02", "2020-01-03"] {
        let dir = root.0.join("backups/daily").join(day);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("snapshot.txt"), day).unwrap();
    }

    fs::create_dir_all(root.0.join("debug")).unwrap();
    let d_old = root.0.join("debug/old.log");
    let d_new = root.0.join("debug/new.log");
    let f_old = fs::File::create(&d_old).unwrap();
    f_old.set_len(60 * 1024 * 1024).unwrap();
    let f_new = fs::File::create(&d_new).unwrap();
    f_new.set_len(60 * 1024 * 1024).unwrap();

    std::thread::sleep(std::time::Duration::from_millis(5));
    let report = compact_data_root(&root.0, 7, None, false).unwrap();
    assert_eq!(report.tickets_before_lines, 3);
    assert_eq!(report.tickets_after_lines, 2, "old terminal folded out, recent terminal kept");
    assert_eq!(report.tickets_archived_lines, 1);
    assert!(root.0.join("archive/2020-01/tickets-archive.jsonl").exists());
    assert_eq!(report.bugs_before_lines, 2);
    assert_eq!(report.bugs_after_lines, 1);
    assert_eq!(report.bugs_archived_lines, 1);
    assert!(root.0.join("archive/2020-01/bugs-archive.jsonl").exists());
    let hot_tickets = fs::read_to_string(root.0.join("tickets.jsonl")).unwrap();
    assert_eq!(hot_tickets.lines().count(), 2);
    assert!(hot_tickets.contains("T-open"));
    assert!(hot_tickets.contains("T-recent"));
    assert!(!hot_tickets.contains("T-old"));
    assert_eq!(report.usage_before_lines, 2);
    assert_eq!(report.usage_after_lines, 1);
    assert!(root.0.join("archive/2020-01/usage-archive.jsonl.gz").exists());
    assert_eq!(report.tasks_packed, 1);
    assert!(report.task_files_packed >= 1);
    assert!(!root.0.join("tasks/task-old").exists());
    let pack = root.0.join("archive/2020-01/proj-1.pack.jsonl");
    let idx = root.0.join("archive/2020-01/proj-1.pack.jsonl.idx");
    assert!(pack.exists());
    assert!(idx.exists());
    assert!(fs::read_to_string(pack).unwrap().contains("journal.jsonl"));
    assert_eq!(report.backups_moved, 1);
    let remaining: Vec<_> = fs::read_dir(root.0.join("backups/daily"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(remaining.len(), 2);
    assert!(report.debug_bytes_reclaimed >= 60 * 1024 * 1024);
    assert!(!d_old.exists());
    assert!(root.0.join("archive/.last-compact.json").exists());

    // Second pass is idempotent and must not re-archive already folded hot records.
    let second = compact_data_root(&root.0, 7, None, false).unwrap();
    assert_eq!(second.tickets_archived_lines, 0);
    assert_eq!(second.bugs_archived_lines, 0);
    assert_eq!(second.tasks_packed, 0);
    let dry = compact_data_root(&root.0, 7, None, true).unwrap();
    assert!(dry.dry_run);
}
