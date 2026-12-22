//! Whitebox behavioral regression tests for Z2F `@chip:circuit-pure` turn-context circuits:
//! - `S5TurnContextTailProjectionPlan` (`s5_turn_context_plan/tail.rs`)
//! - `S5TurnContextPrefixAndResumePlan` (`s5_turn_context_plan/prefix.rs`)
//! - `S5StepContextBudgetPlan` (`s5_turn_context_plan/step_budget.rs`)
//! - `S5AgyContextPreparationPlan` (`s5_turn_context_plan/agy_context.rs`)

use ha_operators::context_op::budget::{Budget, TokenCursor};
use ha_operators::dag_sched_op::{
    ManagerScopeDiagnosis, PrioritizedRunnableTask, ScopeStateCounts, ScopeTaskAnomaly,
};
use ha_operators::fsm::evaluate_project_swarm_concurrency_policy;
use ha_operators::subjects::s5_turn_context_plan::{
    s5_agy_context_preparation_plan, s5_step_context_budget_plan,
    s5_turn_context_prefix_and_resume_plan, s5_turn_context_tail_projection_plan,
    AdmittedAgyContextOutcome, AdmittedStepContextBudgetOutcome, AgyContextPrepContext,
    AgyContextPrepRequest, StepBudgetPlan, StepContextBudgetContext, StepContextBudgetRequest,
    TurnContextPrefixContext, TurnContextPrefixRequest, TurnContextTailContext,
    TurnContextTailRequest, TurnLayout, DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_types::{
    CachedLiveTurnContext, CheckpointData, ConsoleAgentRole, GoalPatchEntry, ImageAttachment,
    InboxNotices, JournalEntry, MessageRole, ModelMessage, ProjectConcurrencyConfig,
    ReusableAgySessionSnapshot, TaskSnapshot, TaskStatus, ToolDefinition, TurnCheckpointTail,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

fn read_operator_source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read ha-operators source file")
}

fn sample_task(task_id: &str, holder: &str) -> TaskSnapshot {
    serde_json::from_value(json!({
        "taskId": task_id,
        "title": format!("Task {task_id}"),
        "directive": "初始主目标",
        "projectId": "proj-z2f",
        "agentKey": holder,
        "currentOwner": holder,
        "ownerEpoch": 1,
        "status": "running",
        "stage": "executing",
        "turnCount": 2,
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:05:00Z",
    }))
    .expect("valid TaskSnapshot")
}

#[test]
fn z2f_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s5_turn_context_plan/tail.rs",
        "src/subjects/s5_turn_context_plan/prefix.rs",
        "src/subjects/s5_turn_context_plan/step_budget.rs",
        "src/subjects/s5_turn_context_plan/agy_context.rs",
    ] {
        let src = read_operator_source(rel);
        assert!(
            src.lines()
                .take(5)
                .any(|line| line.trim() == "// @chip:circuit-pure"),
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2f_prefix_and_tail_preserve_handoff_followups_goal_patches_swarm_and_diagnosis() {
    let mut snap = sample_task("task-z2f-tail", "proj-z2f:explicit");
    snap.executor_notice = Some("shell command denied by policy".into());
    snap.delivery_version = 3;
    snap.manager_rejection_reason = Some("请补齐边界条件断言".into());
    snap.active_goal_patch_seq = 2;
    snap.goal_patches = vec![
        GoalPatchEntry {
            patch_seq: 1,
            ts: "2026-12-21T00:01:00Z".into(),
            text: "补丁一：保持零分支".into(),
            delivery_event_id: None,
        },
        GoalPatchEntry {
            patch_seq: 2,
            ts: "2026-12-21T00:02:00Z".into(),
            text: "补丁二：输出回执".into(),
            delivery_event_id: None,
        },
    ];
    let ckpt = CheckpointData {
        checkpoint_id: "ckpt-z2f-1".into(),
        turn_count: 1,
        outcome: "continued".into(),
        title: "阶段一交接".into(),
        summary: "已完成静态扫描".into(),
        detail: "交接细节".into(),
        created_at: "2026-12-21T00:00:30Z".into(),
        ..Default::default()
    };
    snap.checkpoints = vec![ckpt.clone()];
    snap.active_checkpoint_id = Some("ckpt-z2f-1".into());
    snap.checkpoint = Some(ckpt);

    let img: ImageAttachment = serde_json::from_value(json!({
        "mimeType": "image/png",
        "dataUrl": "data:image/png;base64,aGVsbG8=",
        "name": "arch.png",
    }))
    .expect("valid ImageAttachment");
    let entries = vec![
        JournalEntry {
            seq: 1,
            ts: "2026-12-21T00:00:01Z".into(),
            kind: "task.created".into(),
            data: BTreeMap::from([("directive".into(), json!("初始主目标"))]),
        },
        JournalEntry {
            seq: 2,
            ts: "2026-12-21T00:00:30Z".into(),
            kind: "checkpoint".into(),
            data: BTreeMap::from([
                ("checkpointId".into(), json!("ckpt-z2f-1")),
                ("outcome".into(), json!("continued")),
            ]),
        },
        JournalEntry {
            seq: 3,
            ts: "2026-12-21T00:02:00Z".into(),
            kind: "task.input".into(),
            data: BTreeMap::from([
                ("text".into(), json!("补丁二：输出回执")),
                ("source".into(), json!("amend")),
                ("isHumanOrigin".into(), json!(true)),
                ("images".into(), serde_json::to_value(vec![img]).unwrap()),
            ]),
        },
        JournalEntry {
            seq: 4,
            ts: "2026-12-21T00:03:00Z".into(),
            kind: "task.input".into(),
            data: BTreeMap::from([
                ("text".into(), json!("用户补充确认：继续推进")),
                ("source".into(), json!("user")),
                ("isHumanOrigin".into(), json!(true)),
            ]),
        },
        JournalEntry {
            seq: 5,
            ts: "2026-12-21T00:03:30Z".into(),
            kind: "task.stall_self_wake".into(),
            data: BTreeMap::from([("nudge".into(), json!("框架检测到子任务完成"))]),
        },
        JournalEntry {
            seq: 6,
            ts: "2026-12-21T00:04:00Z".into(),
            kind: "provider.escalation".into(),
            data: BTreeMap::from([
                ("childTaskId".into(), json!("child-failed-1")),
                ("text".into(), json!("子任务 Provider 连续超时")),
            ]),
        },
    ];

    let prefix_ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: "proj-z2f:explicit",
        role: ConsoleAgentRole::Explicit,
        journal_entries: &entries,
        static_system_prompt: "SYS-Z2F".into(),
        memory_prompt: Some("MEM-Z2F".into()),
        persona_prompt: Some("PERSONA-Z2F".into()),
        mail_history: &[],
        cached_live: None,
    };
    let prefix = s5_turn_context_prefix_and_resume_plan()
        .run(
            &prefix_ctx,
            TurnContextPrefixRequest {
                has_candidate_tail: true,
            },
        )
        .expect("prefix plan");
    assert!(!prefix.resumed_live);
    assert!(prefix.handoff_tail_load.is_some());
    assert!(prefix
        .messages
        .iter()
        .any(|m| m.content.contains("<folded-goal-patches through-seq=\"2\">")));

    let failed_children = HashSet::from(["child-failed-1".to_string()]);
    let diag = ManagerScopeDiagnosis {
        state_counts: ScopeStateCounts {
            total: 2,
            running: 1,
            failed: 1,
            ..Default::default()
        },
        live_active_ids: vec!["task-z2f-tail".into()],
        available_slots: 4,
        anomalies: vec![ScopeTaskAnomaly {
            task_id: "child-failed-1".into(),
            title: "Child Failed".into(),
            status: TaskStatus::Failed,
            kind: "provider_failed".into(),
            reason: "timeout".into(),
            recommended_action: "retry_or_reassign".into(),
        }],
        prioritized_runnable: vec![PrioritizedRunnableTask {
            task_id: "task-z2f-tail".into(),
            title: "Main".into(),
            status: TaskStatus::Running,
            bottleneck_score: 5,
            write_scope: vec![],
        }],
        concurrent_batch_ids: vec!["task-z2f-tail".into()],
    };
    let swarm_policy = evaluate_project_swarm_concurrency_policy(&ProjectConcurrencyConfig {
        high_concurrency: true,
        max_concurrency: 8,
        berserk_mode: true,
    });
    let saved_tail = TurnCheckpointTail {
        checkpoint_id: "ckpt-z2f-1".into(),
        retained_steps: 1,
        prompt_pending: true,
        tail: vec![ModelMessage {
            role: MessageRole::User,
            content: "交接保留定向消息".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        }],
    };
    let tail_ctx = TurnContextTailContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: "proj-z2f:explicit",
        journal_entries: &entries,
        mail_history: &[],
        active_failed_provider_children: &failed_children,
        manager_diagnosis: Some(&diag),
        project_swarm_policy: Some(swarm_policy),
        prefix_plan: prefix,
        saved_tail: Some(saved_tail),
    };
    let assembled = s5_turn_context_tail_projection_plan()
        .run(
            &tail_ctx,
            TurnContextTailRequest {
                include_manager_diagnosis: true,
            },
        )
        .expect("tail projection");

    assert_eq!(assembled.layout.retained_steps, 1);
    assert!(assembled.layout.resume_prompt.is_some());
    assert!(!assembled.layout.inbox.directed_positions.is_empty());
    assert_eq!(assembled.layout.latest_instruction, "用户补充确认：继续推进");
    let joined = assembled
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n---\n");
    assert!(joined.contains("<checkpoint-pointer active=\"ckpt-z2f-1\">"));
    assert!(joined.contains("<manager-delivery-rejection delivery-version=\"3\">"));
    assert!(joined.contains("（附带图片见本条）"));
    assert!(joined.contains("用户补充确认：继续推进"));
    assert!(joined.contains("[框架自愈唤醒 @ 2026-12-21T00:03:30Z]"));
    assert!(joined.contains("<runtime-executor-notice count=\"1\">"));
    assert!(joined.contains("<runtime-provider-notice count=\"1\">"));
    assert!(joined.contains("berserkMode=\"true\""));
    assert!(joined.contains("<manager-scope-diagnosis anomalies=\"1\" runnable=\"1\">"));
}

#[test]
fn z2f_warm_resume_emits_goal_patch_pointer_on_unseen_patch() {
    let mut snap = sample_task("task-z2f-warm", "proj-z2f:explicit");
    snap.active_goal_patch_seq = 2;
    snap.goal_patches = vec![GoalPatchEntry {
        patch_seq: 2,
        ts: "2026-12-21T00:02:00Z".into(),
        text: "热恢复新增目标补丁".into(),
        delivery_event_id: None,
    }];
    let entries = vec![JournalEntry {
        seq: 1,
        ts: "2026-12-21T00:00:01Z".into(),
        kind: "task.created".into(),
        data: BTreeMap::from([("directive".into(), json!("初始主目标"))]),
    }];
    let cached = CachedLiveTurnContext {
        inbox: Some(InboxNotices::default()),
        holder: "proj-z2f:explicit".into(),
        role: ConsoleAgentRole::Explicit,
        workspace_cwd: None,
        checkpoint_count: 0,
        seen_journal_len: 1,
        seen_goal_patch_seq: 1,
        folded_goal_patch_seq: 1,
        messages: vec![
            ModelMessage {
                role: MessageRole::System,
                content: "SYS-LOCKED".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "初始主目标".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Assistant,
                content: "已执行第一轮".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
        ],
    };
    let prefix = s5_turn_context_prefix_and_resume_plan()
        .run(
            &TurnContextPrefixContext {
                policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                snap: &snap,
                holder: "proj-z2f:explicit",
                role: ConsoleAgentRole::Explicit,
                journal_entries: &entries,
                static_system_prompt: "SYS-LOCKED".into(),
                memory_prompt: None,
                persona_prompt: None,
                mail_history: &[],
                cached_live: Some(cached),
            },
            TurnContextPrefixRequest {
                has_candidate_tail: false,
            },
        )
        .expect("warm prefix");
    assert!(prefix.resumed_live);

    let empty_failed = HashSet::new();
    let assembled = s5_turn_context_tail_projection_plan()
        .run(
            &TurnContextTailContext {
                policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                snap: &snap,
                holder: "proj-z2f:explicit",
                journal_entries: &entries,
                mail_history: &[],
                active_failed_provider_children: &empty_failed,
                manager_diagnosis: None,
                project_swarm_policy: None,
                prefix_plan: prefix,
                saved_tail: None,
            },
            TurnContextTailRequest {
                include_manager_diagnosis: false,
            },
        )
        .expect("warm tail");
    assert_eq!(assembled.layout.seen_goal_patch_seq, 2);
    assert!(assembled.messages.iter().any(|m| {
        m.content.contains("<goal-patch-pointer ") && m.content.contains("热恢复新增目标补丁")
    }));
}

#[test]
fn z2f_step_context_budget_and_agy_context_preserve_send_rotation_and_resume_contracts() {
    let snap = sample_task("task-z2f-budget", "proj-z2f:implicit");
    let tools = vec![ToolDefinition {
        name: "file.read".into(),
        description: "Read file".into(),
        parameters: json!({"type": "object", "properties": {}}),
    }];
    let budget = Budget::for_window_with_threshold(131072, 90, 0, &tools);
    let mut inbox = InboxNotices::default();
    inbox.directed_positions.push(4);
    let layout = TurnLayout {
        inbox,
        journal_len: 1,
        checkpoint_count: 0,
        input_scan_seq: 0,
        seen_goal_patch_seq: 0,
        folded_goal_patch_seq: 0,
        frozen_len: 2,
        history_boundary: 0,
        has_handoff: false,
        token_cursor: TokenCursor::default(),
        retained_steps: 0,
        resume_prompt: None,
        latest_instruction: "初始主目标".into(),
    };
    let messages = vec![
        ModelMessage {
            role: MessageRole::System,
            content: "SYS".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::User,
            content: "初始主目标".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Assistant,
            content: "step-1".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Assistant,
            content: "step-2".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::User,
            content: "定向跟进".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Assistant,
            content: "step-3".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
    ];

    let normal_out = s5_step_context_budget_plan()
        .run(
            &StepContextBudgetContext {
                policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                task_id: "task-z2f-budget",
                snap: &snap,
                budget: &budget,
                initial_layout: &layout,
                initial_messages: &messages,
                prompt: None,
                preloaded_inputs: &[],
                tail_last_seq: None,
            },
            StepContextBudgetRequest {
                checkpoint_interval_steps: 10,
                keep_recent_steps: 1,
            },
        )
        .expect("normal step budget");
    assert!(matches!(
        normal_out,
        AdmittedStepContextBudgetOutcome::Admitted {
            plan: StepBudgetPlan::Normal { folded: false },
            force_stream: false,
            clear_tools: false,
            ..
        }
    ));

    let rotate_out = s5_step_context_budget_plan()
        .run(
            &StepContextBudgetContext {
                policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                task_id: "task-z2f-budget",
                snap: &snap,
                budget: &budget,
                initial_layout: &layout,
                initial_messages: &messages,
                prompt: None,
                preloaded_inputs: &[],
                tail_last_seq: None,
            },
            StepContextBudgetRequest {
                checkpoint_interval_steps: 2,
                keep_recent_steps: 2,
            },
        )
        .expect("rotation step budget");
    match rotate_out {
        AdmittedStepContextBudgetOutcome::Admitted {
            plan: StepBudgetPlan::RotateCheckpoint(rot),
            force_stream,
            clear_tools,
            ..
        } => {
            assert!(force_stream);
            assert!(!clear_tools);
            assert_eq!(rot.retained_steps, 2);
            assert!(rot.retained.iter().any(|m| m.content == "定向跟进"));
        }
        other => panic!("expected RotateCheckpoint, got {other:?}"),
    }

    let notes = vec![
        None,
        None,
        None,
        None,
        Some("[图片附件说明]".to_string()),
        None,
    ];
    let reusable = ReusableAgySessionSnapshot {
        conversation_id: "conv-z2f-1".into(),
        model: "gemini-2.5-pro".into(),
        prompt_mode: "native".into(),
        cwd: "/tmp/proj-z2f".into(),
        cumulative_tokens: 128,
        turn_count: 1,
        updated_at: "2026-12-21T00:05:00Z".into(),
        last_task_id: Some("prev-task-id".into()),
        provider_id: "agy-default".into(),
        readonly: false,
    };
    let agy_resume = s5_agy_context_preparation_plan()
        .run(
            &AgyContextPrepContext {
                task_id: "task-z2f-budget",
                snap: &snap,
                holder: "proj-z2f:implicit",
                mode: "native",
                cwd_name: "humanagent",
                custom_system_prompt: Some("额外系统约束"),
                budget: &budget,
                initial_layout: &layout,
                initial_messages: &messages,
                initial_image_notes: &notes,
                reminder: None,
                reusable_session: Some(reusable),
                preloaded_inputs: &[],
                tail_last_seq: None,
            },
            AgyContextPrepRequest {
                port: 17890,
                is_native_mode: true,
                readonly: false,
            },
        )
        .expect("agy resume outcome");
    match agy_resume {
        AdmittedAgyContextOutcome::Admitted {
            payload,
            resume_session,
            ..
        } => {
            assert!(resume_session.is_some());
            assert!(payload.contains("task-z2f-budget"));
            assert!(payload.contains("定向跟进"));
            assert!(payload.contains("[图片附件说明]"));
        }
        other => panic!("expected Admitted AGY resume, got {other:?}"),
    }

    let agy_full = s5_agy_context_preparation_plan()
        .run(
            &AgyContextPrepContext {
                task_id: "task-z2f-budget",
                snap: &snap,
                holder: "proj-z2f:implicit",
                mode: "native",
                cwd_name: "humanagent",
                custom_system_prompt: Some("额外系统约束"),
                budget: &budget,
                initial_layout: &layout,
                initial_messages: &messages,
                initial_image_notes: &notes,
                reminder: None,
                reusable_session: None,
                preloaded_inputs: &[],
                tail_last_seq: None,
            },
            AgyContextPrepRequest {
                port: 17890,
                is_native_mode: true,
                readonly: false,
            },
        )
        .expect("agy full payload outcome");
    match agy_full {
        AdmittedAgyContextOutcome::Admitted {
            payload,
            resume_session,
            ..
        } => {
            assert!(resume_session.is_none());
            assert!(payload.contains("[深度客制化提示词]\n额外系统约束"));
            assert!(payload.contains("[图片附件说明]"));
        }
        other => panic!("expected Admitted AGY full payload, got {other:?}"),
    }
}
