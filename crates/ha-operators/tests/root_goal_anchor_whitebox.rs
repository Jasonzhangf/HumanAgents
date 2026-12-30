use std::collections::BTreeMap;
use std::collections::HashSet;

use ha_operators::subjects::s5_turn_context_plan::{
    s5_turn_context_prefix_and_resume_plan, s5_turn_context_tail_projection_plan,
    TurnContextPrefixContext, TurnContextPrefixRequest, TurnContextTailContext,
    TurnContextTailRequest, DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_types::{ConsoleAgentRole, JournalEntry, TaskSnapshot};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;

#[test]
fn answer_input_must_not_overwrite_latest_instruction_in_s5_tail() {
    let policy = DEFAULT_TURN_CONTEXT_POLICY_TABLE;
    let root_goal = "构建每日新闻生产入口并完成正式预演报告";
    let answer_reply = "都是打开的，但是版本太多";

    let snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-root-goal-wb",
        "title": "Daily news production",
        "directive": root_goal,
        "agentKey": "proj-rg:explicit",
        "sessionId": "main",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-29T00:00:00Z",
        "updatedAt": "2026-12-29T00:00:00Z"
    }))
    .expect("construct TaskSnapshot");

    let entries = vec![
        JournalEntry {
            seq: 1,
            ts: "2026-12-29T00:00:01Z".into(),
            kind: "task.input".into(),
            data: BTreeMap::from([
                ("source".into(), json!("user")),
                ("isHumanOrigin".into(), json!(true)),
                ("text".into(), json!(root_goal)),
            ]),
        },
        JournalEntry {
            seq: 2,
            ts: "2026-12-29T00:00:05Z".into(),
            kind: "task.input".into(),
            data: BTreeMap::from([
                ("source".into(), json!("answer")),
                ("isHumanOrigin".into(), json!(true)),
                ("isAnswer".into(), json!(true)),
                ("text".into(), json!(answer_reply)),
            ]),
        },
    ];

    let prefix_ctx = TurnContextPrefixContext {
        policy: &policy,
        snap: &snap,
        holder: "proj-rg:explicit",
        role: ConsoleAgentRole::Explicit,
        journal_entries: &entries,
        static_system_prompt: "SYS".into(),
        memory_prompt: None,
        persona_prompt: None,
        mail_history: &[],
        cached_live: None,
        recent_session_handoff: None,
    };
    let prefix_plan = s5_turn_context_prefix_and_resume_plan()
        .run(
            &prefix_ctx,
            TurnContextPrefixRequest {
                has_candidate_tail: false,
            },
        )
        .expect("prefix plan succeeds");

    let failed_children = HashSet::new();
    let tail_ctx = TurnContextTailContext {
        policy: &policy,
        snap: &snap,
        holder: "proj-rg:explicit",
        journal_entries: &entries,
        mail_history: &[],
        active_failed_provider_children: &failed_children,
        manager_diagnosis: None,
        project_swarm_policy: None,
        swarm_roster: None,
        sandbox_mode: ha_types::SandboxMode::Turbo,
        prefix_plan,
        saved_tail: None,
    };
    let assembled = s5_turn_context_tail_projection_plan()
        .run(
            &tail_ctx,
            TurnContextTailRequest {
                include_manager_diagnosis: false,
            },
        )
        .expect("tail plan succeeds");

    assert_eq!(
        assembled.layout.latest_instruction, root_goal,
        "source=answer verification reply must NOT overwrite layout.latest_instruction (got `{}`)",
        assembled.layout.latest_instruction
    );
}

#[test]
fn resolve_active_round_root_goal_respects_close_boundary_and_skips_answers() {
    use ha_operators::goal_patch_op::{
        extract_human_steering_trajectory, format_checkpoint_tail_task_target_spec,
        resolve_active_round_root_goal,
    };
    use ha_types::{GoalPatchEntry, GoalPatchMode, PlanStep, PlanStepStatus};

    let entries = vec![
        JournalEntry {
            seq: 1,
            ts: "2026-12-29T00:00:01Z".into(),
            kind: "task.input".into(),
            data: BTreeMap::from([
                ("source".into(), json!("user")),
                ("isHumanOrigin".into(), json!(true)),
                ("text".into(), json!("上一轮已完成任务")),
            ]),
        },
        JournalEntry {
            seq: 2,
            ts: "2026-12-29T00:00:02Z".into(),
            kind: "task.closed".into(),
            data: BTreeMap::new(),
        },
        JournalEntry {
            seq: 3,
            ts: "2026-12-29T00:00:03Z".into(),
            kind: "task.input".into(),
            data: BTreeMap::from([
                ("source".into(), json!("answer")),
                ("isHumanOrigin".into(), json!(true)),
                ("isAnswer".into(), json!(true)),
                ("text".into(), json!("确认通过")),
            ]),
        },
        JournalEntry {
            seq: 4,
            ts: "2026-12-29T00:00:04Z".into(),
            kind: "task.input".into(),
            data: BTreeMap::from([
                ("source".into(), json!("user")),
                ("isHumanOrigin".into(), json!(true)),
                ("text".into(), json!("新轮次主干目标：发布多端统计报表")),
            ]),
        },
    ];

    assert_eq!(
        resolve_active_round_root_goal("旧基座指令", &entries, Some(2)),
        "新轮次主干目标：发布多端统计报表"
    );
    assert_eq!(
        resolve_active_round_root_goal("旧基座指令", &entries[..3], Some(2)),
        ""
    );
    assert_eq!(
        resolve_active_round_root_goal("当前轮基座目标", &entries[..1], None),
        "当前轮基座目标"
    );

    let traj = extract_human_steering_trajectory(&entries);
    assert!(
        traj.iter().any(|line| line.starts_with("[回答/验证，非改目标] 确认通过")),
        "expected answer tag in steering trajectory: {traj:?}"
    );

    let patches = vec![GoalPatchEntry {
        patch_seq: 1,
        mode: GoalPatchMode::Append,
        text: "导出 CSV 时保留 UTC 时区".into(),
        ts: "2026-12-29T00:00:05Z".into(),
        delivery_event_id: None,
        goal_id: None,
        goal_status: None,
        linked_task_ids: Vec::new(),
    }];
    let steps = vec![
        PlanStep {
            id: "s1".into(),
            title: "对齐指标口径".into(),
            status: PlanStepStatus::Done,
            previous_title: None,
        },
        PlanStep {
            id: "s2".into(),
            title: "完成导出接口".into(),
            status: PlanStepStatus::InProgress,
            previous_title: None,
        },
    ];
    let spec = format_checkpoint_tail_task_target_spec(
        "新轮次主干目标：发布多端统计报表",
        &patches,
        &steps,
        Some("补齐黑盒校验"),
        Some("ckpt-test-1"),
        true,
    )
    .expect("spec");
    assert!(spec.contains("<task-target-spec checkpoint=\"ckpt-test-1\">"));
    assert!(spec.contains("主条款（Primary Clause"));
    assert!(spec.contains("新轮次主干目标：发布多端统计报表"));
    assert!(spec.contains("- [✓] 对齐指标口径"));
    assert!(spec.contains("- [▶] 完成导出接口"));
    assert!(spec.contains("- [Patch #1] 导出 CSV 时保留 UTC 时区"));
    assert!(spec.contains("补齐黑盒校验"));
    assert!(spec.contains("<active-round-root-goal>"));
}
