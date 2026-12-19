//! Blackbox tests for the unified Checkpoint Tree (`checkpoint.save`/`load`/`tree`/`read`),
//! 3-site `branch_epoch` fencing, child `changed_files` preservation, full-artifact purge,
//! and Memory Agent git-diff change detection gate.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    CheckpointBranchStatus, FileChangeRecord, SubagentRole, TaskStage, TaskStatus, ToolCall,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

struct TestDirs(Vec<PathBuf>);

impl TestDirs {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn alloc(&mut self, prefix: &str) -> PathBuf {
        let tmp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent-tests")
        };
        let base = tmp_root.join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&base).unwrap();
        self.0.push(base.clone());
        base
    }
}

impl Drop for TestDirs {
    fn drop(&mut self) {
        for p in self.0.drain(..) {
            if let Err(err) = std::fs::remove_dir_all(&p) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("cleanup {} failed: {err}", p.display());
                }
            }
        }
    }
}

fn init_git_repo(dir: &std::path::Path) {
    for args in [
        vec!["init"],
        vec!["config", "user.email", "test@example.com"],
        vec!["config", "user.name", "Test"],
    ] {
        let out = Command::new("git").arg("-C").arg(dir).args(&args).output().unwrap();
        assert!(out.status.success(), "git {:?} failed", args);
    }
    std::fs::write(dir.join("README.md"), "hello\n").unwrap();
    for args in [vec!["add", "."], vec!["commit", "-m", "init"]] {
        let out = Command::new("git").arg("-C").arg(dir).args(&args).output().unwrap();
        assert!(out.status.success(), "git {:?} failed", args);
    }
}

fn test_runtime(data_root: PathBuf) -> std::sync::Arc<KernelRuntime> {
    let mut ov = ConfigOverrides::default();
    ov.data_root = Some(data_root);
    ov.headless = Some(true);
    let cfg = resolve_kernel_config(Some(ov));
    KernelRuntime::new(cfg, false)
}

fn record_file_write(rt: &KernelRuntime, task_id: &str, path: &str, token: &str) {
    rt.store
        .append(
            &rt.store.journal_path(task_id),
            "tool.result",
            BTreeMap::from([
                ("name".into(), json!("write_file")),
                ("ok".into(), json!(true)),
                ("fileChange".into(), json!({ "path": path, "added": 1, "removed": 0 })),
            ]),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(task_id),
            "task.updated",
            BTreeMap::from([("accountedDeliverySources".into(), json!([token]))]),
        )
        .unwrap();
}

#[tokio::test]
async fn blackbox_checkpoint_save_tree_load_preserves_review_proof_and_reclaims_children() {
    let mut dirs = TestDirs::new();
    let root = dirs.alloc("ckpt-tree");
    let ws = root.join("repo");
    std::fs::create_dir_all(&ws).unwrap();
    init_git_repo(&ws);
    let rt = test_runtime(root.join("data"));

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent task".into(),
                directive: "Implement feature".into(),
                project_id: Some("proj-ckpt".into()),
                creator_id: Some("proj-ckpt:explicit".into()),
                initial_owner: Some("proj-ckpt:implicit".into()),
                workspace_cwd: Some(ws.display().to_string()),
                write_scope: vec!["src/".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let pid = parent.snapshot.task_id.clone();

    record_file_write(&rt, &pid, "src/main.rs", "self:write:1");
    let snap_with_changes = rt.store.rebuild_task_snapshot(&pid).unwrap();
    assert!(snap_with_changes.changed_files.iter().any(|p| p == "src/main.rs"));
    assert!(snap_with_changes.delivery_version >= 1);
    let baseline_dv = snap_with_changes.delivery_version;

    // Save milestone C1 cleanly
    let c1_res = rt
        .handle_kernel_tool(
            &pid,
            &snap_with_changes,
            "proj-ckpt:implicit",
            &ToolCall {
                call_id: "call-save-1".into(),
                name: "checkpoint.save".into(),
                arguments: json!({
                    "title": "Verified base design",
                    "conclusion": "Interface validated cleanly",
                    "verifiedFacts": ["src/main.rs compiled"],
                    "nextGoal": "Explore strategy A"
                })
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            },
            &[FileChangeRecord {
                path: "src/main.rs".into(),
                added: 1,
                removed: 0,
                diff: None,
                byte_evidence: None,
            }],
        )
        .await
        .expect("checkpoint.save registered");
    assert!(c1_res.ok, "C1 save failed: {}", c1_res.output);
    let c1_json: Value = serde_json::from_str(&c1_res.output).unwrap();
    let c1_id = c1_json["checkpointId"].as_str().unwrap().to_string();

    // Save C2 on strategy A
    let snap_c1 = rt.store.rebuild_task_snapshot(&pid).unwrap();
    let c2_res = rt
        .handle_kernel_tool(
            &pid,
            &snap_c1,
            "proj-ckpt:implicit",
            &ToolCall {
                call_id: "call-save-2".into(),
                name: "checkpoint.save".into(),
                arguments: json!({
                    "title": "Strategy A dead end",
                    "conclusion": "Attempted strategy A",
                })
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            },
            &[],
        )
        .await
        .expect("checkpoint.save C2");
    assert!(c2_res.ok, "C2 save failed: {}", c2_res.output);
    let c2_json: Value = serde_json::from_str(&c2_res.output).unwrap();
    let c2_id = c2_json["checkpointId"].as_str().unwrap().to_string();
    assert_eq!(c2_json["parentCheckpointId"].as_str(), Some(c1_id.as_str()));

    // Spawn a live child worker on the C2 branch.
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Branch A child worker".into(),
                directive: "Run strategy A".into(),
                project_id: Some("proj-ckpt".into()),
                parent_task_id: Some(pid.clone()),
                creator_id: Some("proj-ckpt:implicit".into()),
                initial_owner: Some("proj-ckpt:implicit".into()),
                subagent_role: Some(SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let cid = child.snapshot.task_id.clone();
    assert_eq!(child.snapshot.parent_branch_epoch, Some(0));

    // Modify workspace file before rewind to confirm <workspace-diff> reports it.
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(ws.join("src/extra.rs"), "pub fn extra() {}\n").unwrap();

    // Calling checkpoint.load WITHOUT reclaimChildren=true must fail closed while child is live.
    let snap_c2 = rt.store.rebuild_task_snapshot(&pid).unwrap();
    let blocked_load = rt
        .handle_kernel_tool(
            &pid,
            &snap_c2,
            "proj-ckpt:implicit",
            &ToolCall {
                call_id: "call-load-blocked".into(),
                name: "checkpoint.load".into(),
                arguments: json!({
                    "checkpointId": c1_id,
                    "reason": "Strategy A broke invariants",
                    "lessonLearned": "Use strategy B instead"
                })
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            },
            &[],
        )
        .await
        .expect("checkpoint.load response");
    assert!(!blocked_load.ok, "expected fail-closed refusal when live child exists");
    assert!(
        blocked_load.output.contains(&cid),
        "refusal should name live child {cid}, got: {}",
        blocked_load.output
    );

    // Calling checkpoint.load WITH reclaimChildren=true stops child, increments branch_epoch,
    // abandons C2, moves active cursor back to C1, and preserves changed_files & delivery_version.
    let load_res = rt
        .handle_kernel_tool(
            &pid,
            &snap_c2,
            "proj-ckpt:implicit",
            &ToolCall {
                call_id: "call-load-ok".into(),
                name: "checkpoint.load".into(),
                arguments: json!({
                    "checkpointId": c1_id,
                    "reason": "Strategy A broke invariants",
                    "lessonLearned": "Use strategy B instead",
                    "reclaimChildren": true
                })
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            },
            &[],
        )
        .await
        .expect("checkpoint.load response");
    assert!(load_res.ok, "checkpoint.load failed: {}", load_res.output);
    let load_json: Value = serde_json::from_str(&load_res.output).unwrap();
    assert_eq!(load_json["branchEpoch"].as_u64(), Some(1));
    assert_eq!(load_json["reclaimedChildren"], json!([cid]));

    // Child must now be Closed/Stopped
    let child_after = rt.get_task(&cid).unwrap().snapshot;
    assert_eq!(child_after.stage, Some(TaskStage::Closed));
    assert_eq!(child_after.status, TaskStatus::Stopped);

    // Rebuilt parent must keep changed_files & delivery_version, clear latest_verification
    let parent_after = rt.store.rebuild_task_snapshot(&pid).unwrap();
    assert_eq!(parent_after.active_checkpoint_id.as_deref(), Some(c1_id.as_str()));
    assert_eq!(parent_after.branch_epoch, 1);
    assert!(parent_after.changed_files.iter().any(|p| p == "src/main.rs"));
    assert_eq!(parent_after.delivery_version, baseline_dv);
    assert!(parent_after.latest_verification.is_none());
    let c2_after = parent_after
        .checkpoints
        .iter()
        .find(|c| c.checkpoint_id == c2_id)
        .unwrap();
    assert_eq!(c2_after.branch_status, CheckpointBranchStatus::Abandoned);

    // Inspect tree & paginated trace via checkpoint.tree and checkpoint.read(includeTrace=true)
    let tree_res = rt
        .handle_kernel_tool(
            &pid,
            &parent_after,
            "proj-ckpt:implicit",
            &ToolCall {
                call_id: "call-tree".into(),
                name: "checkpoint.tree".into(),
                arguments: BTreeMap::new(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(tree_res.ok);
    let tree_json: Value = serde_json::from_str(&tree_res.output).unwrap();
    assert_eq!(tree_json["activeSpine"].as_array().unwrap().len(), 1);
    assert_eq!(tree_json["abandonedBranches"].as_array().unwrap().len(), 1);

    let read_res = rt
        .handle_kernel_tool(
            &pid,
            &parent_after,
            "proj-ckpt:implicit",
            &ToolCall {
                call_id: "call-read-trace".into(),
                name: "checkpoint.read".into(),
                arguments: json!({
                    "checkpointId": c2_id,
                    "includeTrace": true,
                    "offset": 0,
                    "limit": 20
                })
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(read_res.ok);
    let read_json: Value = serde_json::from_str(&read_res.output).unwrap();
    assert!(read_json["traceEntries"].is_array());
}

#[tokio::test]
async fn blackbox_branch_epoch_fences_stale_child_return_and_merges_valid_child() {
    let mut dirs = TestDirs::new();
    let root = dirs.alloc("epoch-fence");
    let rt = test_runtime(root.join("data"));

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Epoch parent".into(),
                directive: "Root work".into(),
                project_id: Some("proj-ep".into()),
                creator_id: Some("proj-ep:explicit".into()),
                initial_owner: Some("proj-ep:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let pid = parent.snapshot.task_id.clone();

    let stale_child = rt
        .create_task(
            TaskCreateInput {
                title: "Old branch worker".into(),
                directive: "Old exploration".into(),
                project_id: Some("proj-ep".into()),
                parent_task_id: Some(pid.clone()),
                creator_id: Some("proj-ep:implicit".into()),
                initial_owner: Some("proj-ep:implicit".into()),
                subagent_role: Some(SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let stale_id = stale_child.snapshot.task_id.clone();
    assert_eq!(stale_child.snapshot.parent_branch_epoch, Some(0));
    record_file_write(&rt, &stale_id, "src/stale.rs", "self:write:1");

    let stale_reviewer = rt
        .create_task(
            TaskCreateInput {
                title: "Old branch reviewer".into(),
                directive: "Review old branch".into(),
                project_id: Some("proj-ep".into()),
                parent_task_id: Some(pid.clone()),
                creator_id: Some("proj-ep:implicit".into()),
                initial_owner: Some("proj-ep:implicit".into()),
                subagent_role: Some(SubagentRole::Reviewer),
                reviewed_delivery_version: Some(1),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let stale_rev_id = stale_reviewer.snapshot.task_id.clone();
    assert_eq!(stale_reviewer.snapshot.parent_branch_epoch, Some(0));

    // Save C1 then advance parent branch_epoch to 1 cleanly on store (simulating race before stop)
    let save_res = rt
        .handle_kernel_tool(
            &pid,
            &rt.get_task(&pid).unwrap().snapshot,
            "proj-ep:implicit",
            &ToolCall {
                call_id: "ep-save".into(),
                name: "checkpoint.save".into(),
                arguments: json!({
                    "title": "Base C1",
                    "conclusion": "Base milestone",
                })
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    let c1_id = serde_json::from_str::<Value>(&save_res.output).unwrap()["checkpointId"]
        .as_str()
        .unwrap()
        .to_string();

    rt.store
        .append(
            &rt.store.journal_path(&pid),
            "checkpoint.branched",
            BTreeMap::from([
                ("targetCheckpointId".into(), json!(c1_id)),
                ("abandonedIds".into(), json!([])),
                ("reason".into(), json!("switch branch")),
                ("lessonLearned".into(), json!("abandon stale")),
            ]),
        )
        .unwrap();
    let rebuilt_p = rt.store.rebuild_task_snapshot(&pid).unwrap();
    assert_eq!(rebuilt_p.branch_epoch, 1);

    // Reload runtime cleanly so RuntimeState reflects branch_epoch = 1
    let rt2 = test_runtime(root.join("data"));
    let reloaded_p = rt2.get_task(&pid).unwrap().snapshot;
    assert_eq!(reloaded_p.branch_epoch, 1);
    let valid_child = rt2
        .create_task(
            TaskCreateInput {
                title: "New branch worker".into(),
                directive: "New exploration".into(),
                project_id: Some("proj-ep".into()),
                parent_task_id: Some(pid.clone()),
                creator_id: Some("proj-ep:implicit".into()),
                initial_owner: Some("proj-ep:implicit".into()),
                subagent_role: Some(SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    assert_eq!(valid_child.snapshot.parent_branch_epoch, Some(1));
    record_file_write(&rt2, &valid_child.snapshot.task_id, "src/valid_b.rs", "self:write:1");

    // Stale child returning must be fenced from polluting parent's changed_files
    let stale_rebuilt = rt2.store.rebuild_task_snapshot(&stale_id).unwrap();
    let _ = rt2.try_return_ownership_to_creator_with_report(
        &stale_id,
        &stale_rebuilt,
        "proj-ep:implicit",
        "succeeded",
        None,
        "stale return",
        None,
        None,
    );
    let p_after_stale = rt2.store.rebuild_task_snapshot(&pid).unwrap();
    assert!(!p_after_stale.changed_files.iter().any(|p| p == "src/stale.rs"));

    // Valid child returning merges its changed_files into parent via task.child_changes_merged
    let valid_rebuilt = rt2.store.rebuild_task_snapshot(&valid_child.snapshot.task_id).unwrap();
    let _ = rt2.try_return_ownership_to_creator_with_report(
        &valid_child.snapshot.task_id,
        &valid_rebuilt,
        "proj-ep:implicit",
        "succeeded",
        None,
        "valid return",
        None,
        None,
    );
    let p_after_valid = rt2.store.rebuild_task_snapshot(&pid).unwrap();
    assert!(
        p_after_valid.changed_files.iter().any(|p| p == "src/valid_b.rs"),
        "parent must retain child changed_files before T+1 child purge"
    );

    // Stale branch Reviewer return must NOT publish review.receipt onto parent
    let stale_rev_rebuilt = rt2.store.rebuild_task_snapshot(&stale_rev_id).unwrap();
    let _ = rt2.try_return_ownership_to_creator_with_report(
        &stale_rev_id,
        &stale_rev_rebuilt,
        "proj-ep:implicit",
        "succeeded",
        Some("approved"),
        "stale approval",
        Some("/Volumes/extension/tmp/humanagent/fake-report.md"),
        Some(1),
    );
    let p_entries = rt2.store.replay(&rt2.store.journal_path(&pid));
    assert!(
        !p_entries.iter().any(|e| e.kind == "review.receipt"),
        "stale-branch Reviewer return must never publish review.receipt onto parent"
    );
}

#[tokio::test]
async fn blackbox_ttl_purge_cleans_all_artifacts_bottom_up_respecting_parent_closed() {
    let mut dirs = TestDirs::new();
    let root = dirs.alloc("ttl-purge");
    let data_root = root.join("data");
    let rt = test_runtime(data_root.clone());

    let root_old = rt
        .create_task(
            TaskCreateInput {
                title: "Old scanned root".into(),
                directive: "Work".into(),
                project_id: Some("proj-ttl".into()),
                creator_id: Some("proj-ttl:explicit".into()),
                initial_owner: Some("proj-ttl:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let root_id = root_old.snapshot.task_id.clone();
    let child_ready = rt
        .create_task(
            TaskCreateInput {
                title: "Ready subagent".into(),
                directive: "Sub work".into(),
                project_id: Some("proj-ttl".into()),
                parent_task_id: Some(root_id.clone()),
                subagent_role: Some(SubagentRole::Worker),
                creator_id: Some("proj-ttl:implicit".into()),
                initial_owner: Some("proj-ttl:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let child_id = child_ready.snapshot.task_id.clone();

    let open_parent = rt
        .create_task(
            TaskCreateInput {
                title: "Still open parent".into(),
                directive: "Waiting user".into(),
                project_id: Some("proj-ttl".into()),
                creator_id: Some("proj-ttl:explicit".into()),
                initial_owner: Some("proj-ttl:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let open_id = open_parent.snapshot.task_id.clone();
    let child_blocked = rt
        .create_task(
            TaskCreateInput {
                title: "Child under open parent".into(),
                directive: "Wait".into(),
                project_id: Some("proj-ttl".into()),
                parent_task_id: Some(open_id.clone()),
                subagent_role: Some(SubagentRole::Worker),
                creator_id: Some("proj-ttl:implicit".into()),
                initial_owner: Some("proj-ttl:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let child_blocked_id = child_blocked.snapshot.task_id.clone();

    rt.store
        .append(
            &rt.store.journal_path(&child_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("closedBy".into(), json!("proj-ttl:implicit")),
            ]),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&root_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("closedBy".into(), json!("proj-ttl:explicit")),
            ]),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&root_id),
            "task.memory_scanned",
            BTreeMap::from([("scannedAt".into(), json!("2026-12-01T00:00:00Z"))]),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&child_blocked_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("closedBy".into(), json!("proj-ttl:implicit")),
            ]),
        )
        .unwrap();

    // Plant all artifact classes for child_id
    let ckpt_idx = rt.store.checkpoint_index_path(&child_id);
    std::fs::create_dir_all(ckpt_idx.parent().unwrap()).unwrap();
    std::fs::write(&ckpt_idx, "{}\n").unwrap();
    let agy_img_dir = data_root.join("artifacts").join("agy-images").join(&child_id);
    std::fs::create_dir_all(&agy_img_dir).unwrap();
    std::fs::write(agy_img_dir.join("img.png"), "png").unwrap();

    // Reload runtime cleanly from disk so RuntimeState reflects Closed + memory_scanned_at
    drop(rt);
    let rt2 = test_runtime(data_root.clone());
    let future = chrono::Utc::now() + chrono::Duration::days(10);
    let sweep = rt2.run_storage_retention_sweep_at(future, 1024 * 1024 * 1024, 0);
    assert_eq!(sweep["purgedTasksCount"].as_u64(), Some(2));

    // child_id & root_id purged bottom-up (with all artifacts); child_blocked kept while parent open!
    assert!(rt2.get_task(&child_id).is_none());
    assert!(rt2.get_task(&root_id).is_none());
    assert!(rt2.get_task(&child_blocked_id).is_some());
    assert!(!rt2.store.task_dir(&child_id).exists());
    assert!(!ckpt_idx.exists());
    assert!(!agy_img_dir.exists());
}

#[tokio::test]
async fn blackbox_memory_audit_git_diff_gate_skips_unchanged_and_stamps_scanned() {
    let mut dirs = TestDirs::new();
    let root = dirs.alloc("mem-gate");
    let ws = root.join("repo");
    std::fs::create_dir_all(&ws).unwrap();
    init_git_repo(&ws);
    let data_root = root.join("data");
    let rt = test_runtime(data_root.clone());

    rt.upsert_synced_workspace(
        Some("ws-mem"),
        "Proj Mem",
        ws.to_str().unwrap(),
        Some("proj-mem"),
        Some("Proj Mem"),
        false,
    )
    .unwrap();
    let root_task = rt
        .create_task(
            TaskCreateInput {
                title: "Standard task".into(),
                directive: "Do work".into(),
                project_id: Some("proj-mem".into()),
                creator_id: Some("proj-mem:explicit".into()),
                initial_owner: Some("proj-mem:implicit".into()),
                workspace_cwd: Some(ws.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&root_task.snapshot.task_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("closedBy".into(), json!("proj-mem:explicit")),
            ]),
        )
        .unwrap();

    drop(rt);
    let rt2 = test_runtime(data_root.clone());
    let closed_snap = rt2.get_task(&root_task.snapshot.task_id).unwrap().snapshot;
    let audit = rt2
        .create_task(
            TaskCreateInput {
                title: "Memory audit".into(),
                directive: "Audit".into(),
                project_id: Some("proj-mem".into()),
                task_category: Some(ha_types::TaskCategory::MemoryAudit),
                memory_audit_source_task_ids: vec![closed_snap.task_id.clone()],
                agent_key: Some("proj-mem:memory".into()),
                initial_owner: Some("proj-mem:memory".into()),
                workspace_cwd: Some(ws.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    rt2.record_completed_memory_audit_watermarks(&audit.snapshot);

    let refreshed = rt2.store.rebuild_task_snapshot(&closed_snap.task_id).unwrap();
    assert!(refreshed.memory_scanned_at.is_some());
    assert!(data_root.join("memory").join("audit-watermarks.json").exists());

    let spawned = rt2.run_daily_memory_audit();
    assert!(
        !spawned.iter().any(|id| {
            rt2.get_task(id)
                .is_some_and(|t| t.snapshot.project_id.as_deref() == Some("proj-mem"))
        }),
        "unchanged project with no unscanned tasks must be skipped"
    );
}
