//! Blackbox regression tests for DAG open-circuit fixes:
//! - BUG-proj-787818a8-0171: Swarm tools stay authorized across Explicit, Implicit, Worker, Reviewer
//!   while the model-exposed surface stays fixed at 20 primitives.
//! - BUG-proj-787818a8-0172: managed_exec completion TOCTOU race guard on turn.end
//! - BUG-proj-787818a8-0173: Implicit manager_diagnosis enabled

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::turn_tool_policy_op::{resolve_turn_tool_policy, TurnToolPolicyInput};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    ConsoleAgentRole, SubagentRole, ToolCall, INBOX_PRESENTED,
};
use serde_json::json;
use std::collections::BTreeMap;

fn tool_names(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
) -> Vec<String> {
    resolve_turn_tool_policy(&TurnToolPolicyInput {
        role,
        subagent_role,
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: true,
        project_has_inflight_execution: false,
        has_enabled_mcp_servers: false,
    })
    .allowed_names
    .into_iter()
    .map(ToString::to_string)
    .collect()
}

#[test]
fn role_tool_surfaces_expose_required_swarm_visibility_tools() {
    let explicit = tool_names(ConsoleAgentRole::Explicit, None);
    assert!(explicit.contains(&"swarm.list".into()), "explicit={explicit:?}");
    assert!(explicit.contains(&"swarm.read".into()), "explicit={explicit:?}");
    assert!(explicit.contains(&"swarm.board".into()), "explicit={explicit:?}");

    let implicit = tool_names(ConsoleAgentRole::Implicit, None);
    assert!(implicit.contains(&"swarm.list".into()), "implicit={implicit:?}");
    assert!(implicit.contains(&"swarm.read".into()), "implicit={implicit:?}");
    assert!(implicit.contains(&"swarm.board".into()), "implicit={implicit:?}");
    assert!(implicit.contains(&"swarm.rewire".into()), "implicit={implicit:?}");

    let worker = tool_names(ConsoleAgentRole::Implicit, Some(SubagentRole::Worker));
    assert!(worker.contains(&"swarm.read".into()), "worker={worker:?}");
    assert!(worker.contains(&"swarm.post".into()), "worker={worker:?}");
    assert!(worker.contains(&"swarm.board".into()), "worker={worker:?}");

    let reviewer = tool_names(ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer));
    assert!(reviewer.contains(&"swarm.read".into()), "reviewer={reviewer:?}");
    assert!(reviewer.contains(&"swarm.board".into()), "reviewer={reviewer:?}");
}

#[tokio::test]
async fn turn_end_rejects_unread_managed_exec_completion_then_allows_after_presented() {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        std::path::PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    std::fs::create_dir_all(&temp_root).expect("create temp root");
    let tmp = tempfile::Builder::new()
        .prefix("ha-dag-open-circuits-")
        .tempdir_in(temp_root)
        .expect("create dag open circuits tempdir");
    let dir = tmp.path().to_path_buf();
    let ws_dir = dir.join("ws");
    std::fs::create_dir(&ws_dir).expect("create ws dir");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "Proj").unwrap();
    let explicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);
    let implicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Implicit);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent".into(),
                directive: "Lead".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "Worker probe".into(),
                directive: "Run cargo test".into(),
                project_id: Some(proj.id.clone()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let wid = worker.snapshot.task_id.clone();

    // Simulate background managed_exec completion arriving while the LLM was still thinking.
    let mut input_data = BTreeMap::new();
    input_data.insert("source".into(), json!("managed_exec"));
    input_data.insert("deliveryEventId".into(), json!("exec-batch:exec-5328a5ac"));
    input_data.insert("text".into(), json!("[托管命令完成回投 exec-5328a5ac] exitCode=0"));
    input_data.insert("isHumanOrigin".into(), json!(false));
    let input_entry = rt
        .store
        .append(&rt.store.journal_path(&wid), "task.input", input_data)
        .unwrap();

    let turn_end_call = ToolCall {
        call_id: "te-1".into(),
        name: "turn.end".into(),
        arguments: BTreeMap::from([
            ("outcome".into(), json!("succeeded")),
            ("deliveryOutcome".into(), json!("handed_off")),
            ("summary".into(), json!("已释放槽位待唤醒")),
        ]),
    };

    // Must be rejected while the managed_exec completion is unread.
    let rejected = rt
        .handle_kernel_tool(&wid, &worker.snapshot, &implicit_key, &turn_end_call, &[])
        .await
        .unwrap();
    assert!(!rejected.ok, "expected rejection on unread managed_exec input: {}", rejected.output);
    assert!(
        rejected.output.contains("托管命令已在本轮推理期间完成并回投结果"),
        "unexpected error: {}",
        rejected.output
    );
    assert!(
        rejected.output.contains("刚到达的托管命令回投摘要")
            && rejected.output.contains("exec-5328a5ac")
            && rejected.output.contains("exitCode=0"),
        "rejected turn.end must inline unread managed_exec output summary: {}",
        rejected.output
    );
    let still_open = rt.store.rebuild_task_snapshot(&wid).unwrap();
    assert!(
        !still_open.status.is_terminal(),
        "worker must remain non-terminal after rejected turn.end"
    );

    // Once the completion is confirmed presented, turn.end must succeed.
    let mut presented = BTreeMap::new();
    presented.insert("holder".into(), json!(implicit_key));
    presented.insert("taskInputSeq".into(), json!(input_entry.seq));
    presented.insert("noticeSeq".into(), json!(0));
    presented.insert("commSeq".into(), json!(0));
    presented.insert("queued".into(), json!({}));
    rt.store
        .append(&rt.store.journal_path(&wid), INBOX_PRESENTED, presented)
        .unwrap();

    let allowed = rt
        .handle_kernel_tool(&wid, &worker.snapshot, &implicit_key, &turn_end_call, &[])
        .await
        .unwrap();
    assert!(
        allowed.ok,
        "expected turn.end success after inbox_presented: {}",
        allowed.output
    );
}
