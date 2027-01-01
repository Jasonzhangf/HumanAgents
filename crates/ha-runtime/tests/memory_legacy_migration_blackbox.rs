use ha_runtime::KernelRuntime;
use serde_json::Value;
use std::path::PathBuf;

fn setup_runtime(label: &str) -> (std::sync::Arc<KernelRuntime>, PathBuf) {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = base.join(format!("ha-memory-migrate-{label}-{}", uuid::Uuid::new_v4().simple()));
    ha_store::ensure_dir_exists(&dir).expect("create temp data root");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, true), dir)
}

#[test]
fn legacy_suffix_project_memory_and_streams_merge_once_and_orphans_archive_without_loss() {
    let (rt, dir) = setup_runtime("merge");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).expect("create ws");
    let ws = rt.create_workspace_with_machine("MemoryMigrate", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();

    let mem = dir.join("memory");
    let projects = mem.join("projects");
    let streams = mem.join("stream");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::create_dir_all(&streams).unwrap();

    let canonical_md = projects.join(format!("{proj_id}.md"));
    let legacy_md = projects.join(format!("{proj_id}-w2-closeout.md"));
    let orphan_md = projects.join("proj-deadbeef-orphan.md");
    std::fs::write(&canonical_md, "# Canonical\n\n- keep me\n").unwrap();
    std::fs::write(&legacy_md, "# Legacy closeout\n\n- legacy fact\n").unwrap();
    std::fs::write(&orphan_md, "# Unmapped orphan\n\n- preserve me\n").unwrap();

    let canonical_stream = streams.join(format!("{proj_id}.jsonl"));
    let legacy_stream = streams.join(format!("{proj_id}-closeout.jsonl"));
    let orphan_stream = streams.join("proj-deadbeef-orphan.jsonl");
    std::fs::write(
        &canonical_stream,
        r#"{"seq":1,"ts":"2026-12-07T00:00:00Z","kind":"memory.stream","data":{"projectId":"P","summary":"canonical"}}
"#
        .replace("P", &proj_id),
    )
    .unwrap();
    std::fs::write(
        &legacy_stream,
        r#"{"seq":1,"ts":"2026-12-07T01:00:00Z","kind":"memory.stream","data":{"projectId":"P","summary":"legacy"}}
"#
        .replace("P", &proj_id),
    )
    .unwrap();
    std::fs::write(
        &orphan_stream,
        r#"{"seq":1,"ts":"2026-12-07T02:00:00Z","kind":"memory.stream","data":{"projectId":"proj-deadbeef","summary":"orphan"}}
"#,
    )
    .unwrap();

    let actions = rt.migrate_legacy_project_memory_artifacts();
    assert_eq!(actions.len(), 4, "expected 2 merges + 2 orphan archives: {actions:?}");

    let merged_md = std::fs::read_to_string(&canonical_md).unwrap();
    assert!(merged_md.contains("- keep me"));
    assert!(merged_md.contains("- legacy fact"));
    assert!(merged_md.contains(&format!("migrated-legacy-project-memory:{proj_id}-w2-closeout")));
    assert!(!legacy_md.exists(), "legacy memory source must be archived out of projects/");
    assert!(!orphan_md.exists(), "unmappable orphan must leave active projects/");
    let archived_orphan =
        mem.join("archive/legacy-project-memory-migration/orphan-projects/proj-deadbeef-orphan.md");
    assert_eq!(
        std::fs::read_to_string(archived_orphan).unwrap(),
        "# Unmapped orphan\n\n- preserve me\n",
        "orphan archive must preserve original bytes"
    );

    let merged_stream = std::fs::read_to_string(&canonical_stream).unwrap();
    let lines: Vec<Value> = merged_stream
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "legacy stream entry must merge into canonical stream");
    assert_eq!(lines[0]["seq"], 1);
    assert_eq!(lines[1]["seq"], 2, "merged stream entry must get fresh monotonic seq");
    assert_eq!(lines[1]["data"]["summary"], "legacy");
    assert!(!legacy_stream.exists(), "legacy stream source must be archived");
    assert!(!orphan_stream.exists(), "unmappable orphan stream must leave active stream/");
    let archived_stream =
        mem.join("archive/legacy-project-memory-migration/orphan-streams/proj-deadbeef-orphan.jsonl");
    assert!(std::fs::read_to_string(archived_stream)
        .unwrap()
        .contains("\"summary\":\"orphan\""));

    // Idempotent second pass: nothing left to migrate.
    let second = rt.migrate_legacy_project_memory_artifacts();
    assert!(second.is_empty(), "second migration pass must be a no-op: {second:?}");
    let merged_again = std::fs::read_to_string(&canonical_md).unwrap();
    assert_eq!(
        merged_again.matches("legacy fact").count(),
        1,
        "merged content must not duplicate across repeated migrations"
    );
}
