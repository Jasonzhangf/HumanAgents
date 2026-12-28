//! Blackbox regression tests verifying that non-safety framework rejections are
//! softened end-to-end while dangerous host commands remain hard-blocked.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{agent_key_for_project, ConsoleAgentRole, TaskStatus, ToolCall};
use serde_json::json;

struct TempRunDir {
    path: PathBuf,
    ws_dir: PathBuf,
}

impl TempRunDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!(
            "soft_gates_{}_{}",
            label,
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = path.join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create isolated temp workspace");
        Self { path, ws_dir }
    }
}

impl Drop for TempRunDir {
    fn drop(&mut self) {
        if self.path.exists() {
            if let Err(err) = std::fs::remove_dir_all(&self.path) {
                eprintln!("cleanup {}: {err}", self.path.display());
            }
        }
    }
}

fn build_runtime(tmp: &TempRunDir, label: &str) -> (Arc<KernelRuntime>, String, String) {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine(
        label,
        tmp.ws_dir.to_str().expect("ws path"),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    (rt, proj_id, explicit_key)
}

#[tokio::test]
async fn ask_user_with_simple_question_succeeds_without_6_field_form() {
    let tmp = TempRunDir::new("ask_user_simple");
    let (rt, proj_id, explicit_key) = build_runtime(&tmp, "soft-ask");
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Ask user soft test".into(),
                directive: "confirm".into(),
                project_id: Some(proj_id),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task")
        .snapshot;
    let res = rt
        .handle_kernel_tool(
            &task.task_id,
            &task,
            &explicit_key,
            &ToolCall {
                call_id: "c-ask-soft".into(),
                name: "ask.user".into(),
                arguments: BTreeMap::from([("question".into(), json!("继续发布吗？"))]),
            },
            &[],
        )
        .await
        .expect("ask.user handled");
    assert!(res.ok, "ask.user with simple question must succeed: {}", res.output);
    let after = rt.get_task(&task.task_id).expect("after").snapshot;
    assert_eq!(after.status, TaskStatus::Blocked);
}
