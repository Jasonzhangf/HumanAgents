use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use serde_json::json;
use std::collections::BTreeMap;

struct Temp(std::path::PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn checkpoint_details_fold_only_on_a_trigger_and_the_boundary_survives_restart() {
    let root = Temp(std::env::temp_dir().join(format!("ha-fold-{}", uuid::Uuid::new_v4())));
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg.clone(), true);
    let path = rt.store.journal_path("fold");
    rt.store
        .append(
            &path,
            "task.created",
            BTreeMap::from([
                ("title".into(), json!("fold")),
                ("directive".into(), json!("keep working")),
            ]),
        )
        .unwrap();
    let append = |rt: &KernelRuntime, n: usize| {
        rt.store
            .append(
                &path,
                "checkpoint",
                BTreeMap::from([
                    ("checkpointId".into(), json!(format!("c{n}"))),
                    ("outcome".into(), json!("succeeded")),
                    ("title".into(), json!(format!("title-{n}"))),
                    ("summary".into(), json!(format!("summary-{n}"))),
                    ("detail".into(), json!(format!("detail-{n}!"))),
                    ("turnCount".into(), json!(n)),
                ]),
            )
            .unwrap();
    };
    let render = |rt: &KernelRuntime| {
        rt.build_task_checkpoints_context(&rt.store.rebuild_task_snapshot("fold").unwrap())
    };
    let recent = ha_operators::context_op::layers::HISTORY.recent;
    let total = 350usize;
    let last_folded = total - recent;
    let first_expanded = last_folded + 1;
    let second_expanded = first_expanded + 1;
    for i in 1..=total {
        append(&rt, i);
    }
    rt.store
        .ensure_hierarchical_checkpoint_index("fold", 0, 262144)
        .unwrap();
    assert!(
        render(&rt).contains("detail-1!"),
        "a search index is not a fold"
    );
    rt.store
        .append(&path, "turn.compacted", BTreeMap::new())
        .unwrap();
    let folded = render(&rt);
    assert!(folded.contains("title-1 — summary-1"));
    assert!(!folded.contains(&format!("detail-{last_folded}!")));
    assert!(folded.contains(&format!("detail-{first_expanded}!")));
    assert_eq!(folded.matches("detail-").count(), recent);
    drop(rt);
    let rt = KernelRuntime::new(cfg, true);
    assert_eq!(render(&rt), folded);
    append(&rt, 351);
    let appended = render(&rt);
    assert!(appended.starts_with(&folded));
    assert!(appended.contains("detail-351!"));
    assert_eq!(appended.matches("detail-").count(), recent + 1);
    // A checkpoint written during a fold belongs after its input snapshot.
    append(&rt, 352);
    rt.store
        .append(
            &path,
            "turn.compacted",
            BTreeMap::from([("historyThroughId".into(), json!(format!("c{first_expanded}")))]),
        )
        .unwrap();
    let next = render(&rt);
    assert!(!next.contains(&format!("detail-{first_expanded}!")));
    assert!(next.contains(&format!("detail-{second_expanded}!")));
    assert!(next.contains("detail-351!"));
    assert!(next.contains("detail-352!"));
    rt.store
        .append(
            &path,
            "checkpoint.removed",
            BTreeMap::from([("checkpointId".into(), json!(format!("c{first_expanded}")))]),
        )
        .unwrap();
    let after_removal = render(&rt);
    assert!(!after_removal.contains(&format!("detail-{last_folded}!")));
    assert!(after_removal.contains(&format!("detail-{second_expanded}!")));
}
