use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use ha_types::{TaskStage, TaskStatus};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ha-{tag}-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn archived_packed_tasks_remain_transparently_readable_and_live_ledger_seq_stays_monotonic() {
    let root = TempRoot::new("step4-pack-fallback");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        model: Some("fixture".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg.clone(), true);
    let old_ts = "2020-02-10T00:00:00Z";

    // 1. Seed a live ticket through runtime store so `seq_cache` is warm BEFORE compaction.
    let tickets_path = root.0.join("tickets.jsonl");
    let mut t1 = BTreeMap::new();
    t1.insert("ticketId".into(), json!("T-old"));
    t1.insert("projectId".into(), json!("proj-1"));
    t1.insert("kind".into(), json!("bug"));
    t1.insert("title".into(), json!("old resolved"));
    t1.insert("description".into(), json!("desc"));
    t1.insert("status".into(), json!("resolved"));
    t1.insert("assigneeAgentKey".into(), json!("proj-1:implicit"));
    t1.insert("fromAgentKey".into(), json!("proj-1:explicit"));
    t1.insert("createdAt".into(), json!(old_ts));
    t1.insert("updatedAt".into(), json!(old_ts));
    rt.store().append(&tickets_path, "ticket.created", t1).unwrap();

    let mut t2 = BTreeMap::new();
    let now_ts = chrono::Utc::now().to_rfc3339();
    t2.insert("ticketId".into(), json!("T-open"));
    t2.insert("projectId".into(), json!("proj-1"));
    t2.insert("kind".into(), json!("bug"));
    t2.insert("title".into(), json!("still open"));
    t2.insert("description".into(), json!("desc"));
    t2.insert("status".into(), json!("open"));
    t2.insert("assigneeAgentKey".into(), json!("proj-1:implicit"));
    t2.insert("fromAgentKey".into(), json!("proj-1:explicit"));
    t2.insert("createdAt".into(), json!(now_ts));
    t2.insert("updatedAt".into(), json!(now_ts));
    rt.store().append(&tickets_path, "ticket.created", t2).unwrap();

    // 2. Create an old closed task with journal + trace entries, then backdate timestamps.
    let store = rt.store();
    let mut created = BTreeMap::new();
    created.insert("title".into(), json!("Archived Historical Task"));
    created.insert("directive".into(), json!("Verify pack/idx transparent readback"));
    created.insert("projectId".into(), json!("proj-1"));
    store
        .append(&store.journal_path("task-old-1"), "task.created", created)
        .unwrap();

    let mut closed = BTreeMap::new();
    closed.insert("outcome".into(), json!("succeeded"));
    closed.insert("summary".into(), json!("archived cleanly"));
    store
        .append(&store.journal_path("task-old-1"), "task.closed", closed)
        .unwrap();

    let mut trace = BTreeMap::new();
    trace.insert("callId".into(), json!("c-1"));
    trace.insert("name".into(), json!("read_file"));
    trace.insert("ok".into(), json!(true));
    trace.insert("output".into(), json!("packed trace output"));
    store
        .append(&store.trace_path("task-old-1"), "tool.completed", trace)
        .unwrap();

    let jpath = store.journal_path("task-old-1");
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

    // 3. Run runtime-coordinated compaction: `tasks/task-old-1` directory is packed & removed.
    let report = rt.run_compaction(7, None, false).expect("compaction succeeds");
    assert_eq!(report.tasks_packed, 1);
    assert!(
        !root.0.join("tasks/task-old-1").exists(),
        "packed closed task directory must be removed from hot tasks/"
    );

    // 4. Transparent cold-pack read fallback: snapshot, full journal replay, tail trace read,
    // and post-restart on-demand `get_task` / `get_task_full` all succeed without pinning RAM!
    let rebuilt = store
        .rebuild_task_snapshot("task-old-1")
        .expect("packed archived task must still rebuild snapshot transparently from .pack.jsonl/.idx");
    assert_eq!(rebuilt.title, "Archived Historical Task");
    assert_eq!(rebuilt.status, TaskStatus::Succeeded);
    assert_eq!(rebuilt.stage, Some(TaskStage::Closed));

    let journal_entries = store.replay(&store.journal_path("task-old-1"));
    assert_eq!(journal_entries.len(), 2);
    assert_eq!(journal_entries[0].kind, "task.created");
    assert_eq!(journal_entries[1].kind, "task.closed");

    let trace_entries = store.replay_tail(&store.trace_path("task-old-1"), 10, 64 * 1024);
    assert_eq!(trace_entries.len(), 1);
    assert_eq!(
        trace_entries[0].data.get("output").and_then(Value::as_str),
        Some("packed trace output")
    );

    // 5. Appending a new ticket after ledger folding uses invalidated cold seq (2 instead of stale 3).
    let mut t3 = BTreeMap::new();
    t3.insert("ticketId".into(), json!("T-new"));
    t3.insert("projectId".into(), json!("proj-1"));
    t3.insert("kind".into(), json!("feature"));
    t3.insert("title".into(), json!("post-compaction ticket"));
    t3.insert("description".into(), json!("desc"));
    t3.insert("status".into(), json!("open"));
    t3.insert("assigneeAgentKey".into(), json!("proj-1:implicit"));
    t3.insert("fromAgentKey".into(), json!("proj-1:explicit"));
    let appended = rt.store().append(&tickets_path, "ticket.created", t3).unwrap();
    assert_eq!(
        appended.seq, 2,
        "store seq_cache must invalidate folded tickets.jsonl (1 hot line -> next seq = 2)"
    );

    // 6. Fresh reboot does not load cold archived task into RAM `list_tasks`, yet `get_task_full`
    // transparently reconstructs it on demand from `.pack.jsonl/.idx`.
    let rebooted = KernelRuntime::new(cfg, true);
    assert_eq!(
        rebooted.non_archived_task_count(),
        0,
        "cold packed tasks (>7d) must occupy zero hot RuntimeState.tasks slots on boot"
    );
    let cold_projected = rebooted
        .get_task_full("task-old-1")
        .expect("rebooted runtime must reconstruct cold packed task on demand");
    assert_eq!(cold_projected.snapshot.title, "Archived Historical Task");
    assert_eq!(cold_projected.snapshot.status, TaskStatus::Succeeded);
}
