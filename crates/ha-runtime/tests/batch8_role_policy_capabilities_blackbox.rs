use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::export_approval_authority_matrix_json;
use ha_operators::intake_op::chat_agent;
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{default_explicit_agent_for_project, ToolCall, DEFAULT_CEO_AGENT_KEY};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_root(prefix: &str) -> PathBuf {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent-tests")
    };
    let dir = base.join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn batch8_chat_entry_and_patrol_capabilities_are_projected_from_role_policy_table() {
    let matrix = export_approval_authority_matrix_json();
    let rows = matrix["swarmRolePolicies"].as_array().expect("swarmRolePolicies array");
    let scope_of = |id: &str| {
        rows.iter()
            .find(|row| row["id"] == id)
            .and_then(|row| row["scope"].as_object())
            .unwrap_or_else(|| panic!("missing role policy row {id}"))
    };

    for (id, expected) in [
        ("ceo", true),
        ("explicit", true),
        ("auditor_role", true),
        ("tech_master_role", true),
        ("implicit", false),
        ("memory", false),
        ("patrol", false),
    ] {
        assert_eq!(
            scope_of(id).get("chatSurfaceAllowed"),
            Some(&json!(expected)),
            "role {id} chatSurfaceAllowed mismatch"
        );
    }
    for (id, expected) in [("ceo", true), ("patrol", true), ("explicit", false), ("implicit", false)] {
        assert_eq!(
            scope_of(id).get("canManageAllPatrolJobs"),
            Some(&json!(expected)),
            "role {id} canManageAllPatrolJobs mismatch"
        );
    }

    assert!(chat_agent("global:ceo").is_ok());
    assert!(chat_agent("proj-a:ceo").is_err(), "non-global CEO must not enter chat");
    assert!(chat_agent("proj-a:explicit").is_ok());
    assert!(chat_agent("proj-a:auditor").is_ok());
    assert!(chat_agent("proj-a:tech_master").is_ok());
    assert!(chat_agent("proj-a:implicit").is_err());
    assert!(chat_agent("global:memory").is_err());
    assert!(chat_agent("global:patrol").is_err());
}

#[tokio::test]
async fn batch8_patrol_role_keeps_global_patrol_list_and_update_access() {
    let dir = temp_root("ha-batch8-role-policy");
    let ws_a_dir = dir.join("ws-a");
    let ws_b_dir = dir.join("ws-b");
    std::fs::create_dir_all(&ws_a_dir).unwrap();
    std::fs::create_dir_all(&ws_b_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws_a = rt.create_workspace_with_machine("Batch8Alpha", ws_a_dir.to_str().unwrap(), None, None);
    let ws_b = rt.create_workspace_with_machine("Batch8Beta", ws_b_dir.to_str().unwrap(), None, None);
    let proj_a = ws_a.projects[0].id.clone();
    let proj_b = ws_b.projects[0].id.clone();
    let exp_a = default_explicit_agent_for_project(&proj_a);

    let ceo_task = rt
        .create_task(
            TaskCreateInput {
                title: "Batch8 CEO patrol create".into(),
                directive: "create global patrol job".into(),
                project_id: Some("global".into()),
                agent_key: Some(DEFAULT_CEO_AGENT_KEY.into()),
                initial_owner: Some(DEFAULT_CEO_AGENT_KEY.into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let create_res = rt
        .handle_kernel_tool(
            &ceo_task.task_id,
            &ceo_task,
            DEFAULT_CEO_AGENT_KEY,
            &ToolCall {
                call_id: "b8-create-patrol".into(),
                name: "patrol.create".into(),
                arguments: BTreeMap::from([
                    ("title".into(), json!("Batch8 global patrol")),
                    ("description".into(), json!("cross-project patrol ownership")),
                    ("checkPrompt".into(), json!("check all projects")),
                    ("scheduleKind".into(), json!("interval")),
                    ("intervalMinutes".into(), json!(30)),
                    ("targetProjectIds".into(), json!([proj_b.clone()])),
                ]),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(create_res.ok, "CEO patrol.create failed: {}", create_res.output);
    let created: Value = serde_json::from_str(&create_res.output).unwrap();
    let job_id = created["job"]["id"].as_str().expect("created patrol job id").to_string();

    let patrol_task = rt
        .create_task(
            TaskCreateInput {
                title: "Batch8 patrol session".into(),
                directive: "manage global patrol".into(),
                project_id: Some("global".into()),
                agent_key: Some("global:patrol".into()),
                initial_owner: Some("global:patrol".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    assert_eq!(
        ha_operators::intake_op::chat_agent("global:patrol").map(|a| a.role),
        Err(ha_operators::intake_op::IntakeFailure::InvalidAgent)
    );

    let patrol_list = rt
        .handle_kernel_tool(
            &patrol_task.task_id,
            &patrol_task,
            "global:patrol",
            &ToolCall {
                call_id: "b8-patrol-list".into(),
                name: "patrol.list".into(),
                arguments: BTreeMap::new(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(patrol_list.ok, "patrol.list failed: {}", patrol_list.output);
    let listed: Value = serde_json::from_str(&patrol_list.output).unwrap();
    assert!(
        listed["jobs"].as_array().unwrap().iter().any(|j| j["id"] == job_id),
        "global:patrol must list cross-project patrol jobs: {}",
        patrol_list.output
    );

    let patrol_update = rt
        .handle_kernel_tool(
            &patrol_task.task_id,
            &patrol_task,
            "global:patrol",
            &ToolCall {
                call_id: "b8-patrol-update".into(),
                name: "patrol.update".into(),
                arguments: BTreeMap::from([
                    ("jobId".into(), json!(job_id)),
                    ("title".into(), json!("Batch8 global patrol updated")),
                ]),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(patrol_update.ok, "global:patrol must update cross-project patrol jobs: {}", patrol_update.output);

    let exp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Batch8 explicit session".into(),
                directive: "cannot update foreign patrol".into(),
                project_id: Some(proj_a.clone()),
                agent_key: Some(exp_a.clone()),
                initial_owner: Some(exp_a.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let explicit_update = rt
        .handle_kernel_tool(
            &exp_task.task_id,
            &exp_task,
            &exp_a,
            &ToolCall {
                call_id: "b8-explicit-update".into(),
                name: "patrol.update".into(),
                arguments: BTreeMap::from([
                    ("jobId".into(), json!(job_id)),
                    ("title".into(), json!("forbidden explicit update")),
                ]),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!explicit_update.ok, "project explicit must not update foreign-scope patrol job");
    assert!(explicit_update.output.contains("巡检权限隔离"), "unexpected denial: {}", explicit_update.output);
}