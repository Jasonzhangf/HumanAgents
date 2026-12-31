use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::LearnedPermissionStatus;
use ha_runtime::KernelRuntime;
use ha_types::TaskSnapshot;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

fn make_test_runtime(name: &str) -> (Arc<KernelRuntime>, tempfile::TempDir) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir()
    };
    let tmp = tempfile::Builder::new()
        .prefix(&format!("ha-learned-perm-bb-{name}-"))
        .tempdir_in(temp_root)
        .expect("create learned-perm blackbox tempdir");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path().to_path_buf()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, true), tmp)
}

fn make_task_snap(project_id: &str, ws_cwd: &str) -> TaskSnapshot {
    let now = chrono::Utc::now().to_rfc3339();
    serde_json::from_value(json!({
        "taskId": "task-lp-bb-1",
        "title": "learned perm blackbox test",
        "directive": "d",
        "projectId": project_id,
        "workspaceCwd": ws_cwd,
        "ownerEpoch": 1,
        "status": "waiting",
        "createdAt": now,
        "updatedAt": now
    }))
    .expect("TaskSnapshot fixture")
}

#[test]
fn learned_permissions_lifecycle_and_zero_wild_state_write() {
    let (rt, _tmp) = make_test_runtime("lifecycle");
    let snap = make_task_snap("proj-lp-bb", "/ws/main");

    let first = rt
        .record_human_approval_for_learning(&snap, Some("/external/shared/a.rs"), None, false)
        .expect("first approval");
    assert_eq!(first.status, LearnedPermissionStatus::Candidate);

    let second = rt
        .record_human_approval_for_learning(&snap, Some("/external/shared/b.rs"), None, false)
        .expect("second approval");
    assert_eq!(second.status, LearnedPermissionStatus::Active);

    let sec_path = _tmp.path().join("security").join("learned-permissions.json");
    let raw = std::fs::read_to_string(&sec_path).expect("read learned-permissions.json");
    let parsed: Value = serde_json::from_str(&raw).expect("parse json");
    assert_eq!(parsed["entries"][&second.key]["status"], "active");

    let revoked =
        rt.revoke_project_learned_permissions_one_strike("proj-lp-bb", "task_failed", Some("t1"));
    assert_eq!(revoked, 1);

    let raw_after = std::fs::read_to_string(&sec_path).expect("read revoked json");
    let parsed_after: Value = serde_json::from_str(&raw_after).expect("parse revoked json");
    assert_eq!(parsed_after["entries"][&second.key]["status"], "revoked");

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let table_tool = PathBuf::from(std::env::var("HOME").unwrap())
        .join(".agents/skills/table-driven-architecture/scripts/table_tool.py");
    let out = Command::new("python3")
        .arg(&table_tool)
        .arg("audit")
        .arg("--root")
        .arg(&repo_root)
        .arg("--live")
        .arg("--check-code")
        .arg("--strict")
        .output()
        .expect("run table_tool.py audit");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !combined.contains("crates/ha-runtime/src/learned_permissions.rs"),
        "expected zero WILD_STATE_WRITE warnings for learned_permissions.rs, got:\n{combined}"
    );
}
