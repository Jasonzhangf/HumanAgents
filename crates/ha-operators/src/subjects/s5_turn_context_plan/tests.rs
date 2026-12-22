use super::*;
use super::prefix::detect_locked_base_prefix_len;

    use core::mem::size_of;

    #[test]
    fn hot_port_requests_stay_within_64_bytes() {
        assert!(size_of::<TurnContextPrefixRequest>() <= 64);
        assert!(size_of::<TurnContextTailRequest>() <= 64);
        assert!(size_of::<StepContextBudgetRequest>() <= 64);
        assert!(size_of::<AgyContextPrepRequest>() <= 64);
        assert!(size_of::<CheckpointRotationCommitRequest>() <= 64);
    }

    #[test]
    fn cold_policy_table_controls_recent_inputs_cap_and_legacy_wake_notice() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-ctx-1",
            "title": "Context Test",
            "directive": "初始目标",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-16T00:00:01Z".into(),
                kind: "task.created".into(),
                data: BTreeMap::from([("directive".into(), json!("初始目标"))]),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-16T00:00:02Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("text".into(), json!("第一条补充")),
                    ("source".into(), json!("user")),
                    ("isHumanOrigin".into(), json!(true)),
                ]),
            },
            JournalEntry {
                seq: 3,
                ts: "2026-12-16T00:00:03Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("text".into(), json!("第二条补充")),
                    ("source".into(), json!("user")),
                    ("isHumanOrigin".into(), json!(true)),
                ]),
            },
        ];

        let custom_policy = TurnContextPolicyTable {
            recent_inputs_cap: 1,
            ..DEFAULT_TURN_CONTEXT_POLICY_TABLE
        };
        let prefix_ctx = TurnContextPrefixContext {
            policy: &custom_policy,
            snap: &snap,
            holder: "proj:explicit",
            role: ConsoleAgentRole::Explicit,
            journal_entries: &entries,
            static_system_prompt: "SYS".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: None,
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        let empty_failed = HashSet::new();
        let tail_ctx = TurnContextTailContext {
            policy: &custom_policy,
            snap: &snap,
            holder: "proj:explicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: None,
            prefix_plan: prefix,
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(
                &tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();

        let last = assembled.messages.last().unwrap();
        assert!(last.content.contains("count=\"1\""));
        assert!(!last.content.contains("第一条补充"));
        assert!(last.content.contains("第二条补充"));
        assert_eq!(assembled.layout.latest_instruction, "第二条补充");
    }

    #[test]
    fn absorbed_human_steer_interleaves_with_checkpoints_and_never_rehoists_on_cold_restart() {
        assert_eq!(
            evaluate_human_input_timeline_placement(true).unwrap(),
            HumanInputPlacement::FoldIntoCheckpointTimeline
        );
        assert_eq!(
            evaluate_human_input_timeline_placement(false).unwrap(),
            HumanInputPlacement::AppendToLiveTail
        );

        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-chrono-1",
            "title": "Chronological Steer Test",
            "directive": "初始总控任务",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T15:00:00Z",
            "checkpoints": [
                {
                    "checkpointId": "ckpt-1",
                    "title": "阶段一完成",
                    "summary": "完成目录扫描",
                    "detail": "详细阶段一结果",
                    "outcome": "running",
                    "turnCount": 1,
                    "createdAt": "2026-12-16T10:00:00Z"
                },
                {
                    "checkpointId": "ckpt-2",
                    "title": "阶段二完成",
                    "summary": "完成迁移",
                    "detail": "详细阶段二结果",
                    "outcome": "running",
                    "turnCount": 2,
                    "createdAt": "2026-12-16T14:30:00Z"
                }
            ]
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-16T00:00:01Z".into(),
                kind: "task.created".into(),
                data: BTreeMap::from([("directive".into(), json!("初始总控任务"))]),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-16T10:00:00Z".into(),
                kind: "checkpoint".into(),
                data: BTreeMap::from([("checkpointId".into(), json!("ckpt-1"))]),
            },
            JournalEntry {
                seq: 3,
                ts: "2026-12-16T13:58:28Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    (
                        "text".into(),
                        json!("[用户 Steer 转向指令 · 立即生效]\n旧的转向内容"),
                    ),
                    ("rawUserText".into(), json!("历史Steer：迁移到extension")),
                    ("source".into(), json!("steer")),
                    ("isSteer".into(), json!(true)),
                    ("isHumanOrigin".into(), json!(true)),
                ]),
            },
            JournalEntry {
                seq: 4,
                ts: "2026-12-16T14:30:00Z".into(),
                kind: "checkpoint".into(),
                data: BTreeMap::from([("checkpointId".into(), json!("ckpt-2"))]),
            },
            JournalEntry {
                seq: 5,
                ts: "2026-12-16T19:44:38Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("text".into(), json!("最新实时指令：不要停止无关项目")),
                    ("rawUserText".into(), json!("最新实时指令：不要停止无关项目")),
                    ("source".into(), json!("steer")),
                    ("isSteer".into(), json!(true)),
                    ("isHumanOrigin".into(), json!(true)),
                ]),
            },
        ];

        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "global:ceo",
            role: ConsoleAgentRole::Ceo,
            journal_entries: &entries,
            static_system_prompt: "SYS".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: None,
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        let empty_failed = HashSet::new();
        let tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "global:ceo",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: None,
            prefix_plan: prefix,
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(
                &tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();

        let ckpt_layer = assembled
            .messages
            .iter()
            .find(|m| m.content.contains("## 历史对话引用"))
            .expect("checkpoint history layer");
        let pos_ckpt1 = ckpt_layer.content.find("阶段一完成").unwrap();
        let pos_hist_steer = ckpt_layer.content.find("历史Steer：迁移到extension").unwrap();
        let pos_ckpt2 = ckpt_layer.content.find("阶段二完成").unwrap();
        assert!(
            pos_ckpt1 < pos_hist_steer && pos_hist_steer < pos_ckpt2,
            "absorbed human steer must interleave chronologically between ckpt-1 and ckpt-2:\n{}",
            ckpt_layer.content
        );
        assert!(
            !ckpt_layer.content.contains("用户 Steer 转向指令 · 立即生效"),
            "legacy steer wrapper must be stripped in favor of rawUserText"
        );

        let last = assembled.messages.last().unwrap();
        assert!(last.content.starts_with("<latest-user-decisions"));
        assert!(!last.content.contains("历史Steer：迁移到extension"));
        assert!(last.content.contains("最新实时指令：不要停止无关项目"));
        assert_eq!(
            assembled.layout.latest_instruction,
            "最新实时指令：不要停止无关项目"
        );
    }

    #[test]
    fn journal_cursor_helpers_clamp_at_unconsumed_midturn_input() {
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-16T00:00:01Z".into(),
                kind: "task.started".into(),
                data: BTreeMap::new(),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-16T00:00:02Z".into(),
                kind: "model.text".into(),
                data: BTreeMap::new(),
            },
            JournalEntry {
                seq: 3,
                ts: "2026-12-16T00:00:03Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("text".into(), json!("steer now")),
                    ("source".into(), json!("steer")),
                    ("isSteer".into(), json!(true)),
                    ("isHumanOrigin".into(), json!(true)),
                ]),
            },
            JournalEntry {
                seq: 4,
                ts: "2026-12-16T00:00:04Z".into(),
                kind: "tool.result".into(),
                data: BTreeMap::new(),
            },
        ];
        assert_eq!(compute_next_seen_journal_len_pure(&entries, 1), 2);
        assert!(has_unconsumed_midturn_input_pure(&entries, false));
        assert!(has_unconsumed_midturn_input_pure(&entries, true));
    }

    #[test]
    fn rotated_checkpoint_draft_rejects_empty_and_truncates_short_summary() {
        let err = prepare_rotated_checkpoint_draft_input_pure(
            &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            0,
            48_000,
            2,
            "Demo",
            RotationReason::PeriodicStepInterval,
            &[],
            "   ",
        )
        .unwrap_err();
        assert_eq!(err.code, "context.budget.empty_handoff");

        let over_err = prepare_rotated_checkpoint_draft_input_pure(
            &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            50_000,
            48_000,
            2,
            "Demo",
            RotationReason::ContextThresholdExceeded,
            &[],
            "oversized summary",
        )
        .unwrap_err();
        assert_eq!(over_err.code, "context.budget");

        let custom_policy = TurnContextPolicyTable {
            rotation_short_summary_chars: 10,
            ..DEFAULT_TURN_CONTEXT_POLICY_TABLE
        };
        let draft = prepare_rotated_checkpoint_draft_input_pure(
            &custom_policy,
            120,
            48_000,
            3,
            "Demo",
            RotationReason::PeriodicStepInterval,
            &[],
            "1234567890abcdef",
        )
        .unwrap();
        assert_eq!(draft.summary, "123456789…");
        assert_eq!(
            draft.compressed.unwrap().process.as_deref(),
            Some("达到固定步数周期自动压成 Checkpoint")
        );
    }

    #[test]
    fn rotate_checkpoint_preserves_tools_and_forbids_tool_calls_in_compaction_prompt() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-rot-1",
            "title": "Rotation Cache Test",
            "directive": "持续分析代码",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let tools = vec![ha_types::ToolDefinition {
            name: "file.read".into(),
            description: "Read file contents".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }];
        let budget = Budget::for_window_with_threshold(131072, 90, 0, &tools);
        let initial_messages = vec![
            ModelMessage {
                role: MessageRole::System,
                content: "SYS".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "持续分析代码".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Assistant,
                content: "step 1".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Assistant,
                content: "step 2".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
        ];
        let layout = TurnLayout {
            inbox: InboxNotices::default(),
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
            latest_instruction: "持续分析代码".into(),
        };
        let step_ctx = StepContextBudgetContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            task_id: "task-rot-1",
            snap: &snap,
            budget: &budget,
            initial_layout: &layout,
            initial_messages: &initial_messages,
            prompt: None,
            preloaded_inputs: &[],
            tail_last_seq: None,
        };
        let out = s5_step_context_budget_plan()
            .run(
                &step_ctx,
                StepContextBudgetRequest {
                    checkpoint_interval_steps: 1,
                    keep_recent_steps: 0,
                },
            )
            .unwrap();
        match out {
            AdmittedStepContextBudgetOutcome::Admitted {
                plan: StepBudgetPlan::RotateCheckpoint(_),
                clear_tools,
                messages,
                ..
            } => {
                assert!(
                    !clear_tools,
                    "RotateCheckpoint compaction must preserve request.tools for KV prefix cache reuse"
                );
                let prompt_msg = messages.last().expect("compaction prompt message");
                assert!(prompt_msg.content.contains("严禁调用任何工具"));
                assert!(prompt_msg.content.contains("tool_calls 为空"));
            }
            other => panic!("expected RotateCheckpoint admitted outcome, got {other:?}"),
        }
    }

    #[test]
    fn manager_delivery_rejection_appended_at_end_of_active_preserving_prefix() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-rej-1",
            "title": "Rejection Tail Test",
            "directive": "修复接口",
            "ownerEpoch": 1,
            "status": "running",
            "deliveryVersion": 2,
            "managerRejectionReason": "补齐空指针边界单测",
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![JournalEntry {
            seq: 1,
            ts: "2026-12-16T00:00:01Z".into(),
            kind: "task.created".into(),
            data: BTreeMap::from([("directive".into(), json!("修复接口"))]),
        }];
        let prefix_plan = AdmittedTurnContextPrefixPlan {
            messages: vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: "SYS".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: "修复接口".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
            ],
            layout: TurnLayout {
                inbox: InboxNotices::default(),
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
                latest_instruction: "修复接口".into(),
            },
            live: vec![ModelMessage {
                role: MessageRole::Assistant,
                content: "第一轮已完成实现".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            }],
            journal_scan_start: 1,
            resumed_live: true,
            handoff_tail_load: None,
        };
        let empty_failed = HashSet::new();
        let tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: None,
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
            .unwrap();
        let assistant_idx = assembled
            .messages
            .iter()
            .position(|m| m.role == MessageRole::Assistant && m.content == "第一轮已完成实现")
            .expect("existing active assistant message");
        let rejection_idx = assembled
            .messages
            .iter()
            .position(|m| m.content.contains("<manager-delivery-rejection"))
            .expect("manager delivery rejection message");
        assert!(
            rejection_idx > assistant_idx,
            "manager delivery rejection must be appended at end of Active (idx {rejection_idx} > {assistant_idx}) to preserve Active prefix cache"
        );
    }

    #[test]
    fn shared_main_session_warm_resumes_across_succeeded_checkpoint_and_locks_drifted_prefix() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-main-1",
            "title": "Main Session",
            "directive": "初始问题",
            "agentKey": "proj:explicit",
            "currentOwner": "proj:explicit",
            "ownerEpoch": 1,
            "status": "running",
            "checkpoints": [{
                "checkpointId": "ckpt-1",
                "turnCount": 1,
                "outcome": "succeeded",
                "title": "第一轮完成",
                "summary": "已回答初始问题",
                "detail": "详细回复",
                "createdAt": "2026-12-16T00:00:02Z"
            }],
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:05Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-16T00:00:01Z".into(),
                kind: "task.created".into(),
                data: BTreeMap::from([("directive".into(), json!("初始问题"))]),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-16T00:00:02Z".into(),
                kind: "checkpoint".into(),
                data: BTreeMap::from([
                    ("checkpointId".into(), json!("ckpt-1")),
                    ("outcome".into(), json!("succeeded")),
                ]),
            },
            JournalEntry {
                seq: 3,
                ts: "2026-12-16T00:00:03Z".into(),
                kind: "task.closed".into(),
                data: BTreeMap::from([("outcome".into(), json!("succeeded"))]),
            },
            JournalEntry {
                seq: 4,
                ts: "2026-12-16T00:00:04Z".into(),
                kind: "task.started".into(),
                data: BTreeMap::new(),
            },
            JournalEntry {
                seq: 5,
                ts: "2026-12-16T00:00:05Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("text".into(), json!("第二轮追问")),
                    ("source".into(), json!("user")),
                    ("isHumanOrigin".into(), json!(true)),
                ]),
            },
        ];
        let cached = CachedLiveTurnContext {
            inbox: Some(InboxNotices::default()),
            holder: "proj:explicit".into(),
            role: ConsoleAgentRole::Explicit,
            workspace_cwd: None,
            checkpoint_count: 1,
            seen_journal_len: 3,
            seen_goal_patch_seq: 0,
            folded_goal_patch_seq: 0,
            messages: vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: "SYS-V1-LOCKED".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: "MEMORY-V1-LOCKED".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: "初始问题".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::Assistant,
                    content: "第一轮回答".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
            ],
        };
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:explicit",
            role: ConsoleAgentRole::Explicit,
            journal_entries: &entries,
            static_system_prompt: "SYS-V2-DRIFTED-ON-DISK".into(),
            memory_prompt: Some("MEMORY-V2-DRIFTED-ON-DISK".into()),
            persona_prompt: Some("PERSONA-V2-ADDED".into()),
            mail_history: &[],
            cached_live: Some(cached),
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        assert!(
            prefix.resumed_live,
            "shared main session must warm-resume after succeeded checkpoint instead of rebuilding"
        );
        let empty_failed = HashSet::new();
        let tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:explicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: None,
            prefix_plan: prefix,
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(
                &tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        assert_eq!(assembled.messages[0].content, "SYS-V1-LOCKED");
        assert_eq!(assembled.messages[1].content, "MEMORY-V1-LOCKED");
        assert_eq!(assembled.messages[2].content, "初始问题");
        assert_eq!(assembled.messages[3].role, MessageRole::Assistant);
        assert_eq!(assembled.messages[3].content, "第一轮回答");
        assert!(
            assembled.messages.last().unwrap().content.contains("第二轮追问"),
            "new turn input must be appended at the dynamic tail"
        );
    }

    #[test]
    fn checkpoints_default_expanded_window_converges_to_history_recent() {
        assert_eq!(HISTORY.recent, 10);
        let checkpoints: Vec<ha_types::CheckpointData> = (1..=15)
            .map(|i| ha_types::CheckpointData {
                checkpoint_id: format!("ckpt-{i:02}"),
                turn_count: i as u64,
                outcome: "succeeded".into(),
                title: format!("Title {i:02}"),
                summary: format!("Summary {i:02}"),
                detail: format!("UNIQUE-DETAIL-{i:02}"),
                created_at: "2026-12-16T00:00:00Z".into(),
                ..Default::default()
            })
            .collect();
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-hist-1",
            "title": "History Window",
            "directive": "继续",
            "ownerEpoch": 1,
            "status": "running",
            "checkpoints": checkpoints,
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![JournalEntry {
            seq: 1,
            ts: "2026-12-16T00:00:01Z".into(),
            kind: "task.created".into(),
            data: BTreeMap::from([("directive".into(), json!("继续"))]),
        }];
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            role: ConsoleAgentRole::Implicit,
            journal_entries: &entries,
            static_system_prompt: "SYS".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: None,
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        let ckpt_msg = prefix
            .messages
            .iter()
            .find(|m| m.content.contains("历史对话引用"))
            .expect("checkpoints history message");
        for i in 1..=5 {
            assert!(
                ckpt_msg.content.contains(&format!("ref:ckpt-{i:02}")),
                "older checkpoint {i} must remain indexed for checkpoint.read"
            );
            assert!(
                !ckpt_msg.content.contains(&format!("UNIQUE-DETAIL-{i:02}")),
                "older checkpoint {i} outside recent={} window must not expand detail",
                HISTORY.recent
            );
        }
        for i in 6..=15 {
            assert!(
                ckpt_msg.content.contains(&format!("UNIQUE-DETAIL-{i:02}")),
                "recent checkpoint {i} within recent={} window must stay expanded",
                HISTORY.recent
            );
        }
    }

    #[test]
    fn non_shared_task_with_inbox_and_changed_system_prompt_refreshes_instead_of_locking_stale_system() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-child-1",
            "title": "Child Task",
            "directive": "执行子任务",
            "agentKey": "proj:implicit",
            "currentOwner": "proj:implicit",
            "parentTaskId": "task-main-1",
            "ownerEpoch": 1,
            "status": "running",
            "checkpoints": [],
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:02Z",
        }))
        .expect("sample child TaskSnapshot");
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-16T00:00:01Z".into(),
                kind: "task.created".into(),
                data: BTreeMap::from([("directive".into(), json!("执行子任务"))]),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-16T00:00:02Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("text".into(), json!("补充输入")),
                    ("source".into(), json!("parent")),
                ]),
            },
        ];
        let cached = CachedLiveTurnContext {
            inbox: Some(InboxNotices::default()),
            holder: "proj:implicit".into(),
            role: ConsoleAgentRole::Implicit,
            workspace_cwd: None,
            checkpoint_count: 0,
            seen_journal_len: 1,
            seen_goal_patch_seq: 0,
            folded_goal_patch_seq: 0,
            messages: vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: "SYS-OLD".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: "执行子任务".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::Assistant,
                    content: "开始处理".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
            ],
        };
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            role: ConsoleAgentRole::Implicit,
            journal_entries: &entries,
            static_system_prompt: "SYS-NEW-UPGRADED".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: Some(cached),
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        assert!(
            !prefix.resumed_live,
            "non-shared-main task with changed system prompt must refresh instead of warm-locking SYS-OLD"
        );
        assert_eq!(prefix.messages[0].content, "SYS-NEW-UPGRADED");
    }

    #[test]
    fn turn_context_tail_injects_project_swarm_concurrency_policy_notice() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-swarm-ctx",
            "title": "Swarm Policy Context",
            "directive": "Execute project work",
            "agentKey": "proj:implicit",
            "projectId": "proj",
            "ownerEpoch": 1,
            "status": "running",
            "stage": "executing",
            "turnCount": 1,
            "createdAt": "2026-12-17T00:00:00Z",
            "updatedAt": "2026-12-17T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![JournalEntry {
            seq: 1,
            ts: "2026-12-17T00:00:00Z".into(),
            kind: "task.created".into(),
            data: BTreeMap::from([("directive".into(), json!("Execute project work"))]),
        }];
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            role: ConsoleAgentRole::Implicit,
            journal_entries: &entries,
            static_system_prompt: "SYS".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: None,
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        let empty_failed = HashSet::new();
        let serial_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
            &ha_types::ProjectConcurrencyConfig {
                high_concurrency: false,
                max_concurrency: 2,
                berserk_mode: false,
            },
        );
        let serial_tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: Some(serial_policy),
            prefix_plan: prefix.clone(),
            saved_tail: None,
        };
        let serial_assembled = s5_turn_context_tail_projection_plan()
            .run(
                &serial_tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        assert!(serial_assembled.messages.iter().any(|m| {
            m.content
                .contains("<project-swarm-concurrency mode=\"serial\" maxConcurrency=\"2\" maxParallelFanout=\"1\" berserkMode=\"false\">")
        }));

        let parallel_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
            &ha_types::ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 6,
                berserk_mode: false,
            },
        );
        let parallel_tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: Some(parallel_policy),
            prefix_plan: prefix,
            saved_tail: None,
        };
        let parallel_assembled = s5_turn_context_tail_projection_plan()
            .run(
                &parallel_tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        assert!(parallel_assembled.messages.iter().any(|m| {
            m.content
                .contains("<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"6\" maxParallelFanout=\"5\" berserkMode=\"false\">")
        }));
    }

    #[test]
    fn warm_prefix_lock_stops_before_project_swarm_concurrency_wrapper() {
        let msgs = vec![
            ModelMessage {
                role: MessageRole::System,
                content: "SYS".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "Initial Directive".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"6\" maxParallelFanout=\"5\">\npolicy\n</project-swarm-concurrency>".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Assistant,
                content: "working".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
        ];
        assert_eq!(detect_locked_base_prefix_len(&msgs, None), Some(2));
    }

    #[test]
    fn warm_resume_preserves_frozen_prefix_when_swarm_concurrency_flips_across_turns() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-warm-concurrency",
            "title": "Warm Concurrency Prefix",
            "directive": "Coordinate work",
            "agentKey": "proj:implicit",
            "projectId": "proj",
            "ownerEpoch": 1,
            "status": "running",
            "stage": "executing",
            "turnCount": 2,
            "createdAt": "2026-12-18T00:00:00Z",
            "updatedAt": "2026-12-18T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-18T00:00:00Z".into(),
                kind: "task.created".into(),
                data: BTreeMap::from([("directive".into(), json!("Coordinate work"))]),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-18T00:00:01Z".into(),
                kind: "task.started".into(),
                data: BTreeMap::new(),
            },
        ];
        let turn1_msgs = vec![
            ModelMessage {
                role: MessageRole::System,
                content: "SYS".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "Coordinate work".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"6\" maxParallelFanout=\"5\">\nparallel\n</project-swarm-concurrency>".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Assistant,
                content: "step 1 done".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
        ];
        let cached = CachedLiveTurnContext {
            inbox: None,
            holder: "proj:implicit".into(),
            role: ConsoleAgentRole::Implicit,
            workspace_cwd: None,
            checkpoint_count: 0,
            seen_journal_len: entries.len(),
            seen_goal_patch_seq: 0,
            folded_goal_patch_seq: 0,
            messages: turn1_msgs.clone(),
        };
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            role: ConsoleAgentRole::Implicit,
            journal_entries: &entries,
            static_system_prompt: "SYS".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: Some(cached),
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        assert!(prefix.resumed_live);
        assert_eq!(
            prefix.layout.frozen_len, 2,
            "warm prefix lock must stop before <project-swarm-concurrency> wrapper"
        );
        assert_eq!(prefix.messages, turn1_msgs[..2].to_vec());

        let empty_failed = HashSet::new();
        let serial_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
            &ha_types::ProjectConcurrencyConfig {
                high_concurrency: false,
                max_concurrency: 2,
                berserk_mode: false,
            },
        );
        let tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: Some(serial_policy),
            prefix_plan: prefix,
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(
                &tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        assert!(assembled.messages.starts_with(&turn1_msgs));
        assert!(assembled.messages.last().unwrap().content.contains("mode=\"serial\""));
    }

    #[test]
    fn bug_0028_context_layer_order_and_tail_checkpoint_pointer() {
        let pos = |layer: Layer| TURN_LAYERS.iter().position(|r| r.layer == layer).unwrap();
        assert!(
            pos(Layer::System) < pos(Layer::Persona)
                && pos(Layer::Persona) < pos(Layer::Directive)
                && pos(Layer::Directive) < pos(Layer::Memory)
                && pos(Layer::Memory) < pos(Layer::Checkpoints)
                && pos(Layer::Checkpoints) < pos(Layer::Active),
            "prefix order must be System -> Persona -> Directive -> Memory -> Checkpoints -> Active"
        );

        let ckpt = CheckpointData {
            checkpoint_id: "ckpt-1".into(),
            title: "第一步完成".into(),
            summary: "摘要内容".into(),
            detail: "交接详情内容".into(),
            outcome: "continued".into(),
            created_at: "2026-12-18T10:00:00Z".into(),
            ..Default::default()
        };
        let mut snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-bug-0028",
            "title": "Bug 0028 Context Layout",
            "directive": "完成任务",
            "agentKey": "proj:implicit",
            "projectId": "proj",
            "ownerEpoch": 1,
            "status": "running",
            "stage": "executing",
            "turnCount": 1,
            "createdAt": "2026-12-18T10:00:00Z",
            "updatedAt": "2026-12-18T10:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        snap.checkpoints = vec![ckpt.clone()];
        snap.active_checkpoint_id = Some("ckpt-1".into());
        snap.checkpoint = Some(ckpt);
        let entries = vec![JournalEntry {
            seq: 1,
            ts: "2026-12-18T10:00:00Z".into(),
            kind: "checkpoint".into(),
            data: BTreeMap::from([
                ("checkpointId".into(), json!("ckpt-1")),
                ("outcome".into(), json!("continued")),
            ]),
        }];
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            role: ConsoleAgentRole::Implicit,
            static_system_prompt: "SYS".into(),
            memory_prompt: Some("MEM".into()),
            persona_prompt: Some("PERSONA".into()),
            journal_entries: &entries,
            mail_history: &[],
            cached_live: None,
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        assert!(
            !prefix
                .messages
                .iter()
                .any(|m| m.content.contains("<current-checkpoint-handoff")),
            "active handoff must NOT be baked into frozen prefix Layer::Checkpoints"
        );

        let empty_failed = HashSet::new();
        let tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: None,
            prefix_plan: prefix,
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(
                &tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        assert!(
            assembled
                .messages
                .iter()
                .skip(assembled.layout.frozen_len)
                .any(|m| m.content.contains("<checkpoint-pointer active=\"ckpt-1\">")
                    && m.content.contains("<current-checkpoint-handoff ref=\"ckpt-1\">")),
            "active handoff pointer must sit in tail after frozen prefix and Active"
        );
    }

    #[test]
    fn project_swarm_concurrency_notice_includes_berserk_mode_and_single_lead_guidance() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-berserk-ctx",
            "title": "Berserk Policy Context",
            "directive": "Execute project work",
            "agentKey": "proj:explicit",
            "projectId": "proj",
            "ownerEpoch": 1,
            "status": "running",
            "stage": "executing",
            "turnCount": 1,
            "createdAt": "2026-12-20T00:00:00Z",
            "updatedAt": "2026-12-20T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![JournalEntry {
            seq: 1,
            ts: "2026-12-20T00:00:00Z".into(),
            kind: "task.created".into(),
            data: BTreeMap::from([("directive".into(), json!("Execute project work"))]),
        }];
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:explicit",
            role: ConsoleAgentRole::Explicit,
            journal_entries: &entries,
            static_system_prompt: "SYS".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: None,
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        let empty_failed = HashSet::new();
        let parallel_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
            &ha_types::ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 6,
                berserk_mode: false,
            },
        );
        let tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:explicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: Some(parallel_policy),
            prefix_plan: prefix.clone(),
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(
                &tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        let notice = assembled
            .messages
            .iter()
            .find(|m| m.content.starts_with("<project-swarm-concurrency "))
            .map(|m| m.content.as_str())
            .unwrap_or("");
        assert!(
            notice.contains("berserkMode=\"false\""),
            "expected default berserkMode=\"false\" attribute, got: {notice}"
        );
        assert!(
            notice.contains("1 个") || notice.contains("单个"),
            "expected single-lead-per-request guidance, got: {notice}"
        );

        let serial_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
            &ha_types::ProjectConcurrencyConfig {
                high_concurrency: false,
                max_concurrency: 2,
                berserk_mode: true,
            },
        );
        let serial_assembled = s5_turn_context_tail_projection_plan()
            .run(
                &TurnContextTailContext {
                    policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                    snap: &snap,
                    holder: "proj:explicit",
                    journal_entries: &entries,
                    mail_history: &[],
                    active_failed_provider_children: &empty_failed,
                    manager_diagnosis: None,
                    project_swarm_policy: Some(serial_policy),
                    prefix_plan: prefix.clone(),
                    saved_tail: None,
                },
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        let serial_notice = serial_assembled
            .messages
            .iter()
            .find(|m| m.content.starts_with("<project-swarm-concurrency "))
            .map(|m| m.content.as_str())
            .unwrap_or("");
        assert!(
            serial_notice.contains("mode=\"serial\"") && serial_notice.contains("berserkMode=\"false\""),
            "serial mode must clamp berserkMode=\"false\", got: {serial_notice}"
        );

        let berserk_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
            &ha_types::ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 8,
                berserk_mode: true,
            },
        );
        let berserk_assembled = s5_turn_context_tail_projection_plan()
            .run(
                &TurnContextTailContext {
                    policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                    snap: &snap,
                    holder: "proj:explicit",
                    journal_entries: &entries,
                    mail_history: &[],
                    active_failed_provider_children: &empty_failed,
                    manager_diagnosis: None,
                    project_swarm_policy: Some(berserk_policy),
                    prefix_plan: prefix,
                    saved_tail: None,
                },
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        let berserk_notice = berserk_assembled
            .messages
            .iter()
            .find(|m| m.content.starts_with("<project-swarm-concurrency "))
            .map(|m| m.content.as_str())
            .unwrap_or("");
        assert!(
            berserk_notice.contains("mode=\"parallel\"") && berserk_notice.contains("berserkMode=\"true\""),
            "berserk mode must emit berserkMode=\"true\", got: {berserk_notice}"
        );
        assert!(
            berserk_notice.contains("狂暴模式"),
            "berserk notice must describe berserk mode explicitly, got: {berserk_notice}"
        );
    }
