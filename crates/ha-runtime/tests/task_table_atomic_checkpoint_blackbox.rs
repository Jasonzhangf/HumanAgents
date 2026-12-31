use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use ha_operators::context_op::build_compaction_resume_instruction;
use ha_operators::fsm::repeat_tool_guard_op::format_steering_unsaved_progress_pacing_hint;
use ha_operators::goal_patch_op::format_goal_update_check_block;
use ha_operators::subjects::s5_turn_context_plan::{
    s5_turn_context_prefix_and_resume_plan, TurnContextPrefixContext, TurnContextPrefixRequest,
    DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{ConsoleAgentRole, ToolCall};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};

fn make_temp_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-task-table-atomic-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp data root");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, false), dir)
}

fn mk_call(call_id: &str, name: &str, args: Value) -> ToolCall {
    let map: BTreeMap<String, Value> = args
        .as_object()
        .expect("json object")
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    ToolCall {
        call_id: call_id.into(),
        name: name.into(),
        arguments: map,
    }
}

#[tokio::test]
async fn turn_end_handed_off_writes_continued_checkpoint_without_false_completed_reference() {
    let (rt, dir) = make_temp_runtime("handed-off");
    let holder = "proj-ho:explicit";
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "第十二题猫咪穿火圈".into(),
                directive: "完成第十二题并交付".into(),
                project_id: Some("proj-ho".into()),
                creator_id: Some("user".into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    let jp = rt.store.journal_path(&tid);
    rt.store
        .append(&jp, "task.started", BTreeMap::from([("holder".into(), json!(holder))]))
        .expect("start");
    let snap = rt.store.rebuild_task_snapshot(&tid).expect("snap");

    let call = mk_call(
        "te-1",
        "turn.end",
        json!({
            "outcome": "succeeded",
            "deliveryOutcome": "handed_off",
            "goalId": "goal:A",
            "title": "等待第12题制作验收",
            "summary": "Task12 delegated; await callback.",
            "userSummary": "已派发第 12 题制作与验收，等待回调。",
            "closeoutChecklist": {
                "goalsDone": false,
                "resourcesCleaned": true,
                "verified": false
            }
        }),
    );
    let res = rt
        .handle_kernel_tool(&tid, &snap, holder, &call, &[])
        .await
        .expect("turn.end handled");
    assert!(res.ok, "turn.end failed: {}", res.output);

    let after = rt.store.rebuild_task_snapshot(&tid).expect("rebuilt");
    let ckpt = after.checkpoints.last().expect("turn.end checkpoint");
    assert_eq!(ckpt.outcome, "continued", "handed_off checkpoint must be continued");
    assert!(
        !ckpt.tags.iter().any(|t| t == "status:completed"),
        "handed_off checkpoint must NOT carry status:completed tag: {:?}",
        ckpt.tags
    );

    let entries = rt.store.replay(&jp);
    let prefix_ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &after,
        holder,
        role: ConsoleAgentRole::Explicit,
        journal_entries: &entries,
        static_system_prompt: "SYS".into(),
        memory_prompt: None,
        persona_prompt: None,
        mail_history: &[],
        cached_live: None,
        recent_session_handoff: None,
    };
    let plan = s5_turn_context_prefix_and_resume_plan()
        .run(&prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan");
    assert!(
        plan.recent_session_handoff.is_none(),
        "handed_off checkpoint must NOT be emitted as CompletedDeliveryReference: {:?}",
        plan.recent_session_handoff
    );
    ha_store::remove_dir_all_if_exists(&dir).expect("cleanup");
}

#[test]
fn prompts_enforce_update_before_save_and_post_compaction_task_table_review() {
    let check_block = format_goal_update_check_block(Some("Root -> Steering"));
    let update_pos = check_block
        .find("task.op(action=\"update_goal\"")
        .expect("update_goal in goal-update-check");
    let save_pos = check_block
        .find("checkpoint.op(action=\"save\"")
        .expect("checkpoint.save in goal-update-check");
    assert!(
        update_pos < save_pos,
        "goal-update-check must instruct update_goal BEFORE checkpoint.save: {check_block}"
    );
    assert!(check_block.contains("Review"));

    let pacing = format_steering_unsaved_progress_pacing_hint(3, true)
        .expect("pacing hint emitted");
    assert!(
        pacing.find("task.op(action=\"update_goal\"").unwrap()
            < pacing.find("checkpoint.op(action=\"save\"").unwrap(),
        "pacing hint must instruct update_goal BEFORE checkpoint.save: {pacing}"
    );

    let resume = build_compaction_resume_instruction("ckpt-1", 2);
    assert!(
        resume.contains("<task-portfolio-ledger>") && resume.contains("Review"),
        "compaction resume must instruct reviewing rebuilt task table: {resume}"
    );
}
