//! Public queue admission regression for dependency waiting and terminal failure.
//!
//! Failure mode: a dependent must not start before its prerequisite succeeds, then must start
//! exactly once after resume; a stopped prerequisite must make the dependent fail visibly.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{TaskKind, TaskStatus};
use std::fs;

fn runtime(tag: &str) -> (std::sync::Arc<KernelRuntime>, std::path::PathBuf) {
    let data_root = std::env::temp_dir().join(format!(
        "ha-flow-queue-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&data_root).unwrap();
    let config = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_root.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(config, true), data_root)
}

fn task(title: &str, project_id: &str, depends_on: Vec<String>) -> TaskCreateInput {
    TaskCreateInput {
        title: title.into(),
        directive: format!("Complete {title}"),
        project_id: Some(project_id.into()),
        agent_key: Some(ha_types::default_implicit_agent_for_project(project_id)),
        task_kind: Some(TaskKind::Fast),
        depends_on,
        ..Default::default()
    }
}

#[tokio::test]
async fn dependent_waits_without_a_runtime_then_runs_once_and_failed_dependency_fails() {
    let (rt, data_root) = runtime("resume");
    let workspace = rt.create_workspace_with_machine("FlowQueue", &data_root.to_string_lossy(), None, None);
    let project_id = workspace.projects[0].id.clone();
    let upstream = rt
        .create_task(
            task("prerequisite", &project_id, vec![]),
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let dependent = rt
        .create_task(
            task("dependent", &project_id, vec![upstream.task_id.clone()]),
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let waiting = rt.get_task(&dependent.task_id).unwrap().snapshot;
    assert_eq!(waiting.status, TaskStatus::Queued);
    assert_eq!(
        waiting.turn_count, 0,
        "a waiting dependency must not start model execution"
    );

    rt.resume_task_by_actor(&upstream.task_id, &upstream.agent_key.clone().unwrap())
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if rt.get_task(&dependent.task_id).unwrap().snapshot.status == TaskStatus::Succeeded {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("dependent should run after its prerequisite succeeds");
    let completed = rt.get_task(&dependent.task_id).unwrap().snapshot;
    assert_eq!(
        completed.turn_count, 1,
        "the released dependent must execute once"
    );
    drop(rt);
    fs::remove_dir_all(&data_root).unwrap();

    let (rt, data_root) = runtime("failed");
    let workspace = rt.create_workspace_with_machine("FlowQueueFailure", &data_root.to_string_lossy(), None, None);
    let project_id = workspace.projects[0].id.clone();
    let upstream = rt
        .create_task(
            task("stopped prerequisite", &project_id, vec![]),
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.stop_task(&upstream.task_id, "prerequisite stopped")
        .await
        .unwrap();
    let dependent = rt
        .create_task(
            task(
                "failed dependent",
                &project_id,
                vec![upstream.task_id.clone()],
            ),
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let failed = rt.get_task(&dependent.task_id).unwrap().snapshot;
    assert_eq!(failed.status, TaskStatus::Failed);
    assert_eq!(
        failed.turn_count, 0,
        "failed dependency must not start model execution"
    );

    let corrected = rt
        .create_task(
            task(
                "corrected dependent",
                &project_id,
                vec![upstream.task_id.clone()],
            ),
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.steer_task(
        &corrected.task_id,
        "Retry the same work with corrected details",
        vec![],
    )
    .await
    .unwrap();
    let still_blocked = rt.get_task(&corrected.task_id).unwrap().snapshot;
    assert_eq!(still_blocked.status, TaskStatus::Failed);
    assert_eq!(still_blocked.depends_on, vec![upstream.task_id]);
    assert_eq!(
        still_blocked.turn_count, 0,
        "steer must not erase a failed dependency"
    );
    drop(rt);
    fs::remove_dir_all(&data_root).unwrap();
}
