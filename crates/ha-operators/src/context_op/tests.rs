    use super::*;
    use ha_types::MessageRole;

    #[test]
    fn context_op_injects_titles_for_older_and_summary_for_recent() {
        let mk = |id: &str, title: &str, summary: &str| CheckpointData {
            checkpoint_id: id.into(),
            turn_count: 1,
            outcome: "succeeded".into(),
            title: title.into(),
            summary: summary.into(),
            detail: "full detail".into(),
            created_at: "2026-12-03T10:00:00Z".into(),
            ..Default::default()
        };
        let out = build_checkpoints_context_prompt(&[
            mk("c1", "Old title 1", "Old summary 1"),
            mk("c2", "Recent title 2", "Recent summary 2"),
            mk("c3", "Latest title 3", "Latest summary 3"),
        ]);
        assert!(out.contains("历史对话引用"));
        assert!(out.contains("checkpoint.read"));
        assert!(out.contains("[ckpt #1 | 2026-12-03 10:00 | ref:c1] Old title 1 — Old summary 1"));
        assert!(out.contains("[ckpt #2 | 2026-12-03 10:00 | ref:c2] Recent title 2 — Recent summary 2"));
        assert!(out.contains("[ckpt #3 | 2026-12-03 10:00 | ref:c3] Latest title 3 — Latest summary 3"));
    }

    #[test]
    fn live_step_split_keeps_complete_batches_and_original_tail() {
        use budget::{Budget, RotationReason};
        let message = |role, content| ModelMessage {
            role, content, images: vec![], tool_calls: vec![], tool_call_id: None,
        };
        let mut live = vec![message(MessageRole::User, "original handoff".into())];
        for n in 1..=100 {
            let mut assistant = message(MessageRole::Assistant, format!("step-{n}"));
            let calls = [format!("read-{n}"), format!("inspect-{n}")];
            assistant.tool_calls = calls.iter().map(|id| ha_types::ToolCall {
                call_id: id.clone(), name: "read_file".into(),
                arguments: [("path".into(), serde_json::json!(id))].into(),
            }).collect();
            live.push(assistant);
            for id in calls {
                let mut result = message(MessageRole::Tool, format!("result {id}"));
                result.tool_call_id = Some(id);
                live.push(result);
            }
            live.push(message(MessageRole::User, format!("follow-up {n}")));
        }
        let budget = Budget::for_window_with_threshold(131072, 90, 0, &[]);
        let periodic = budget::eval_messages_with_cursor(
            &budget.policy(1, 20),
            budget::Stage::Live,
            budget::TokenCursor::default(),
            true,
            1,
            100,
            0,
            &live,
            None,
        )
        .unwrap();
        assert_eq!(periodic.action, budget::PlanAction::RotateCheckpoint);
        assert_eq!(
            periodic.reason,
            Some(RotationReason::PeriodicStepInterval)
        );
        let split_idx = periodic.retain_from_idx.unwrap();
        assert_eq!(split_idx, 321);
        let (summary, retained) = live.split_at(split_idx);
        let mut summary_probe = summary.to_vec();
        let mut retained_probe = retained.to_vec();
        assert_eq!(sanitize_tool_call_pairing(&mut summary_probe), (0, 0));
        assert_eq!(sanitize_tool_call_pairing(&mut retained_probe), (0, 0));
        assert_eq!(retained[0].content, "step-81");
        assert_eq!(
            retained.iter().filter(|m| m.role == MessageRole::Assistant).count(),
            20
        );
        let noop = budget::eval_messages_with_cursor(
            &budget.policy(1, 20),
            budget::Stage::Live,
            budget::TokenCursor::default(),
            true,
            0,
            20,
            0,
            retained,
            None,
        )
        .unwrap();
        assert_eq!(noop.action, budget::PlanAction::Send);
        let all = budget::eval_messages_with_cursor(
            &budget.policy(1, 0),
            budget::Stage::Live,
            budget::TokenCursor::default(),
            true,
            1,
            100,
            0,
            &live,
            None,
        )
        .unwrap();
        assert_eq!(all.action, budget::PlanAction::RotateCheckpoint);
        assert_eq!(all.retain_from_idx, Some(live.len()));
        // Exact trigger is excluded under threshold pressure: only the newest full batch fits.
        let last_two = &live[live.len() - 8..];
        let base = budget.trigger - (budget.tokens(last_two) - budget.tokens(&[]));
        let short = budget::eval_messages_with_cursor(
            &budget.policy(0, 20),
            budget::Stage::Folded,
            budget::TokenCursor::default(),
            true,
            0,
            0,
            base,
            retained,
            None,
        )
        .unwrap();
        assert_eq!(short.action, budget::PlanAction::RotateCheckpoint);
        let short_idx = short.retain_from_idx.unwrap();
        assert_eq!(&retained[short_idx..], &last_two[4..]);
        let one = budget::eval_messages_with_cursor(
            &budget.policy(0, 20),
            budget::Stage::Folded,
            budget::TokenCursor::default(),
            true,
            0,
            0,
            budget.trigger,
            &retained[short_idx..],
            None,
        )
        .unwrap();
        assert_eq!(one.action, budget::PlanAction::RotateCheckpoint);
        assert_eq!(one.retain_from_idx, Some(retained[short_idx..].len()));
    }

    #[test]
    fn live_turn_compaction_separates_latest_directive_and_completed_tasks() {
        let ckpt = CheckpointData {
            checkpoint_id: "ckpt-prev".into(),
            turn_count: 1,
            outcome: "succeeded".into(),
            title: "旧审计任务".into(),
            summary: "已完成旧审计".into(),
            detail: String::new(),
            created_at: "2026-12-03T10:00:00Z".into(),
            ..Default::default()
        };
        let active = CheckpointData {
            checkpoint_id: "ckpt-current".into(),
            outcome: "continued".into(),
            title: "尚未结束的任务".into(),
            ..ckpt.clone()
        };
        let prompt = build_live_turn_compaction_instruction("请立即修复最新请求的压缩问题", &[ckpt, active]);
        assert!(prompt.contains("用户最新指令与目标"));
        assert!(prompt.contains("请立即修复最新请求的压缩问题"));
        assert!(prompt.contains("历史已完成任务摘要"));
        assert!(prompt.contains("ref:ckpt-prev"));
        assert!(!prompt.contains("ref:ckpt-current"), "active handoff is not a completed assignment");
        assert!(prompt.contains("未完成事项与下一步"));
    }

    #[test]
    fn failed_checkpoints_isolated_to_error_branch_title_only() {
        let ok_ckpt = CheckpointData {
            checkpoint_id: "ckpt-ok".into(),
            turn_count: 1,
            outcome: "succeeded".into(),
            title: "完成接口实现".into(),
            summary: "接口单测通过".into(),
            detail: String::new(),
            created_at: "2026-12-04T10:00:00Z".into(),
            ..Default::default()
        };
        let err_ckpt = CheckpointData {
            checkpoint_id: "ckpt-err".into(),
            turn_count: 2,
            outcome: "failed".into(),
            title: "误用旧参数导致编译失败".into(),
            summary: "HUGE_ERROR_STACK_TRACE_MUST_NOT_LEAK".into(),
            detail: String::new(),
            created_at: "2026-12-04T10:05:00Z".into(),
            ..Default::default()
        };
        let prompt = build_checkpoints_context_prompt(&[ok_ckpt, err_ckpt]);
        assert!(prompt.contains("完成接口实现"));
        assert!(prompt.contains("接口单测通过"));
        assert!(prompt.contains("错误分区索引"));
        assert!(prompt.contains("[error-slot | 2026-12-04 10:05 | ref:ckpt-err] 误用旧参数导致编译失败"));
        assert!(
            !prompt.contains("HUGE_ERROR_STACK_TRACE_MUST_NOT_LEAK"),
            "failed checkpoint summary must never pollute clean main context"
        );
    }

    #[test]
    fn turn_history_without_active_handoff_isolates_abandoned_branches_to_tail() {
        let c1 = CheckpointData {
            checkpoint_id: "ckpt-c1".into(),
            turn_count: 1,
            outcome: "succeeded".into(),
            title: "主线存档 C1".into(),
            summary: "主线验证通过".into(),
            created_at: "2026-12-04T10:00:00Z".into(),
            ..Default::default()
        };
        let c2_abandoned = CheckpointData {
            checkpoint_id: "ckpt-ab-2".into(),
            parent_checkpoint_id: Some("ckpt-c1".into()),
            branch_status: ha_types::CheckpointBranchStatus::Abandoned,
            abandoned_reason: Some("旧路径假设错误".into()),
            abandoned_lesson: Some("不能沿策略 A 继续".into()),
            turn_count: 1,
            outcome: "continued".into(),
            title: "策略 A 死路".into(),
            summary: "策略 A 失败".into(),
            created_at: "2026-12-04T10:05:00Z".into(),
            ..Default::default()
        };
        let ckpts = [c1, c2_abandoned];
        let (rendered_opt, handoff) =
            render_history_index_only(&ckpts, Some("ckpt-c1"), 0, &[]);
        assert!(handoff.is_none());
        let rendered = rendered_opt.expect("history rendered");
        assert!(rendered.contains("ref:ckpt-c1"));
        assert!(!rendered.contains("ckpt #2"), "abandoned node must not appear inline in active spine");
        assert!(!rendered.contains("<abandoned-branches>"));
        let tail = render_abandoned_branches_for_active(&ckpts, Some("ckpt-c1"))
            .expect("abandoned branches tail rendered");
        assert!(tail.contains("<abandoned-branches>"));
        assert!(tail.contains("ref:ckpt-ab-2"));
        assert!(tail.contains("不能沿策略 A 继续"));
    }

    #[test]
    fn static_system_prompt_layers_global_then_role_then_project_workspace() {
        let tmp_a = std::env::temp_dir().join(format!("ha-layer-a-{}", std::process::id()));
        let tmp_b = std::env::temp_dir().join(format!("ha-layer-b-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_a);
        let _ = std::fs::create_dir_all(&tmp_b);
        let _ = std::fs::write(tmp_a.join("AGENTS.md"), "PROJECT_A_ONLY_RULES");
        let _ = std::fs::write(tmp_b.join("AGENTS.md"), "PROJECT_B_ONLY_RULES");

        let p_a = assemble_static_system_prompt_for_role_id("", "ROLE_PROMPT_PLANNER", Some(tmp_a.to_str().unwrap()), None);
        let p_b = assemble_static_system_prompt_for_role_id("", "ROLE_PROMPT_PLANNER", Some(tmp_b.to_str().unwrap()), None);
        let _ = std::fs::remove_dir_all(&tmp_a);
        let _ = std::fs::remove_dir_all(&tmp_b);

        let idx_role_a = p_a.find("ROLE_PROMPT_PLANNER").expect("role prompt present");
        let idx_proj_a = p_a.find("PROJECT_A_ONLY_RULES").expect("project A AGENTS.md present");
        assert!(
            idx_role_a < idx_proj_a,
            "cwd-independent role prompt must precede project-specific AGENTS.md (pi-style layering)"
        );
        let idx_prec_a = p_a
            .find("## Workspace Instructions Precedence")
            .expect("precedence header present");
        assert!(
            idx_role_a < idx_prec_a && idx_prec_a < idx_proj_a,
            "precedence header must appear after role prompt and before appended AGENTS.md"
        );
        let role_end_a = idx_role_a + "ROLE_PROMPT_PLANNER".len();
        let role_end_b = p_b.find("ROLE_PROMPT_PLANNER").unwrap() + "ROLE_PROMPT_PLANNER".len();
        assert_eq!(
            &p_a[..role_end_a],
            &p_b[..role_end_b],
            "same role across different projects/worktrees must share byte-identical prefix through role prompt"
        );
    }

    #[test]
    fn prompt_cache_key_clamps_to_64_chars_deterministically_without_collisions() {
        let long_a = "proj--Volumes-extension-code-very-long-workspace-directory-name-alpha";
        let long_b = "proj--Volumes-extension-code-very-long-workspace-directory-name-bravo";
        let ka1 = build_prompt_cache_key(Some(long_a), ConsoleAgentRole::Explicit, None, "intake", None);
        let ka2 = build_prompt_cache_key(Some(long_a), ConsoleAgentRole::Explicit, None, "intake", None);
        let kb = build_prompt_cache_key(Some(long_b), ConsoleAgentRole::Explicit, None, "intake", None);

        assert!(ka1.len() <= 64, "prompt_cache_key must be <= 64 chars, got {} ({ka1})", ka1.len());
        assert!(kb.len() <= 64, "prompt_cache_key must be <= 64 chars, got {} ({kb})", kb.len());
        assert_eq!(ka1, ka2, "clamped key must be deterministic");
        assert_ne!(ka1, kb, "distinct long project scopes must not collide after clamping");
    }

    #[test]
    fn prompt_cache_key_isolates_concurrent_tasks_and_roles_deterministically() {
        let k_exp_1 = build_prompt_cache_key(Some("proj-a"), ConsoleAgentRole::Explicit, None, "turn", None);
        let k_exp_2 = build_prompt_cache_key(Some("proj-a"), ConsoleAgentRole::Explicit, None, "turn", None);
        let k_imp = build_prompt_cache_key(Some("proj-a"), ConsoleAgentRole::Implicit, None, "turn", None);
        let k_aud = build_prompt_cache_key(
            Some("proj-a"),
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Auditor),
            "turn",
            None,
        );
        let k_rev = build_prompt_cache_key(
            Some("proj-a"),
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Reviewer),
            "turn",
            None,
        );
        let k_intake = build_prompt_cache_key(Some("proj-a"), ConsoleAgentRole::Explicit, None, "intake", None);
        let k_global = build_prompt_cache_key(None, ConsoleAgentRole::Ceo, None, "turn", None);

        let k_task_w1_a = build_prompt_cache_key(
            Some("proj-a"),
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            "turn",
            Some("task-11111111"),
        );
        let k_task_w1_b = build_prompt_cache_key(
            Some("proj-a"),
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            "turn",
            Some("task-11111111"),
        );
        let k_task_w2 = build_prompt_cache_key(
            Some("proj-a"),
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            "turn",
            Some("task-22222222"),
        );

        assert_eq!(k_exp_1, k_exp_2);
        assert_eq!(k_exp_1, "ha-proj-proj-a-explicit");
        assert_eq!(k_imp, "ha-proj-proj-a-implicit");
        assert_eq!(k_aud, "ha-proj-proj-a-auditor");
        assert_eq!(k_rev, "ha-proj-proj-a-reviewer");
        assert_eq!(k_intake, "ha-proj-proj-a-intake-explicit");
        assert_eq!(k_global, format!("ha-proj-{}-ceo", ha_types::DEFAULT_GLOBAL_PROJECT_ID));
        assert_eq!(k_task_w1_a, k_task_w1_b);
        assert_eq!(k_task_w1_a, "ha-task-task-11111111-worker");
        assert_eq!(k_task_w2, "ha-task-task-22222222-worker");
        assert_ne!(k_task_w1_a, k_task_w2, "concurrent tasks in same project must not thrash each other's KV cache");
        assert_ne!(k_exp_1, k_imp);
        assert_ne!(k_imp, k_aud);
        assert_ne!(k_aud, k_rev);
        assert_ne!(k_exp_1, k_intake);
    }

    #[test]
    fn checkpoints_context_prompt_is_strictly_append_only_across_turns() {
        let mk = |id: &str, title: &str, summary: &str| CheckpointData {
            checkpoint_id: id.into(),
            turn_count: 1,
            outcome: "succeeded".into(),
            title: title.into(),
            summary: summary.into(),
            detail: "full detail".into(),
            created_at: "2026-12-05T10:00:00Z".into(),
            ..Default::default()
        };
        let c1 = mk("c1", "Step 1", "Summary 1");
        let c2 = mk("c2", "Step 2", "Summary 2");
        let c3 = mk("c3", "Step 3", "Summary 3");
        let p_turn_2 = build_checkpoints_context_prompt(&[c1.clone(), c2.clone()]);
        let p_turn_3 = build_checkpoints_context_prompt(&[c1, c2, c3]);
        assert!(
            p_turn_3.starts_with(&p_turn_2),
            "appending a new checkpoint must preserve byte-identical prefix of earlier checkpoints for KV cache reuse\n--- turn 2 ---\n{p_turn_2}\n--- turn 3 ---\n{p_turn_3}"
        );
    }

    #[test]
    fn persona_and_user_profile_handles_missing_files_and_orders_soul_before_user() {
        assert!(build_persona_and_user_reference_message(None, None).is_none());
        assert!(build_persona_and_user_reference_message(Some("   "), Some("")).is_none());

        let only_user = build_persona_and_user_reference_message(None, Some("简洁直接回复"))
            .expect("user-only should render");
        assert!(only_user.contains("USER.md"));
        assert!(!only_user.contains("SOUL.md"));

        let only_soul = build_persona_and_user_reference_message(Some("冷静果断"), None)
            .expect("soul-only should render");
        assert!(only_soul.contains("SOUL.md"));
        assert!(!only_soul.contains("USER.md"));

        let both = build_persona_and_user_reference_message(Some("SOUL_BODY"), Some("USER_BODY"))
            .expect("both should render");
        let idx_soul = both.find("SOUL_BODY").unwrap();
        let idx_user = both.find("USER_BODY").unwrap();
        assert!(idx_soul < idx_user, "SOUL.md must precede USER.md for prefix stability");
    }

    #[test]
    fn sanitize_tool_call_pairing_repairs_mid_batch_interrupted_calls_and_drops_orphans() {
        let mk_tc = |id: &str, name: &str| ha_types::ToolCall {
            call_id: id.into(),
            name: name.into(),
            arguments: std::collections::BTreeMap::new(),
        };
        let mut msgs = vec![
            ModelMessage {
                role: MessageRole::User,
                content: "run checks".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Assistant,
                content: String::new(),
                images: vec![],
                tool_calls: vec![
                    mk_tc("call_1", "exec_command"),
                    mk_tc("call_2", "exec_command"),
                    mk_tc("call_3", "read_file"),
                ],
                tool_call_id: None,
            },
            // Only call_1 recorded before abort/block (exact task-c968044f 400 failure mode!)
            ModelMessage {
                role: MessageRole::Tool,
                content: "ok".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: Some("call_1".into()),
            },
            // User resumes after approval
            ModelMessage {
                role: MessageRole::User,
                content: "approved, continue".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            // Stray orphan tool output
            ModelMessage {
                role: MessageRole::Tool,
                content: "orphan".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: Some("call_ghost".into()),
            },
        ];

        let (synthesized, dropped) = sanitize_tool_call_pairing(&mut msgs);
        assert_eq!(synthesized, 2, "must synthesize missing outputs for call_2 and call_3");
        assert_eq!(dropped, 1, "must drop orphan call_ghost output");
        // Second pass must be a 0-mutation no-op
        assert_eq!(sanitize_tool_call_pairing(&mut msgs), (0, 0));
        // Verify exact message order: User, Assistant, Tool(1), Tool(2), Tool(3), User
        assert_eq!(msgs.len(), 6);
        assert_eq!(msgs[2].tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(msgs[3].tool_call_id.as_deref(), Some("call_2"));
        assert_eq!(msgs[4].tool_call_id.as_deref(), Some("call_3"));
        assert_eq!(msgs[5].role, MessageRole::User);
    }

    #[test]
    fn role_workspace_instruction_chip_skips_orchestrator_agents_md_and_lifts_worker_16k_cap() {
        let dir = std::env::temp_dir().join(format!("ha-ctx-role-chip-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let long_agents = format!("# Project Rules\n{}\nFINAL_TAIL_MARKER_14500", "A".repeat(14_400));
        std::fs::write(dir.join("AGENTS.md"), &long_agents).unwrap();
        let cwd = dir.to_str().unwrap();

        for orch in ["ceo", "explicit", "implicit", "memory"] {
            let prompt = assemble_static_system_prompt_for_role_id(
                orch,
                "Role Header",
                Some(cwd),
                Some(&["internal-tools"]),
            );
            assert!(
                !prompt.contains("## Project AGENTS.md"),
                "orchestrator `{orch}` must not inject coding Project AGENTS.md"
            );
        }

        for leaf in ["worker", "reviewer", "auditor"] {
            let prompt = assemble_static_system_prompt_for_role_id(
                leaf,
                "Leaf Header",
                Some(cwd),
                Some(&["internal-tools"]),
            );
            assert!(
                prompt.contains("FINAL_TAIL_MARKER_14500") && !prompt.contains("...(truncated)"),
                "leaf `{leaf}` must receive complete 14.5k AGENTS.md without 3000-char truncation"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skill_md_edit_invalidates_scan_stamp_and_updates_description() {
        let dir = std::env::temp_dir().join(format!("ha-ctx-skill-stamp-{}", uuid::Uuid::new_v4().simple()));
        let skill_dir = dir.join(".agents").join("skills").join("demo-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let skill_md = skill_dir.join("SKILL.md");
        std::fs::write(&skill_md, "---\ndescription: v1 description\n---\nbody\n").unwrap();
        let cwd = dir.to_str().unwrap();

        let scan1 = scan_workspace_instructions_from_disk(Some(cwd));
        assert!(is_raw_workspace_scan_fresh(&scan1));
        assert!(scan1
            .all_skills
            .iter()
            .any(|s| s.name == "demo-skill" && s.description == "v1 description"));

        // Edit SKILL.md without adding/removing directory entries in parent dir.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&skill_md, "---\ndescription: v2 updated description\n---\nbody\n").unwrap();
        assert!(
            !is_raw_workspace_scan_fresh(&scan1),
            "editing an existing SKILL.md must invalidate scan stamp even when parent dir entries are unchanged"
        );

        let scan2 = scan_workspace_instructions_from_disk(Some(cwd));
        assert!(is_raw_workspace_scan_fresh(&scan2));
        assert!(scan2
            .all_skills
            .iter()
            .any(|s| s.name == "demo-skill" && s.description == "v2 updated description"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hot_override_skills_take_precedence_and_fallback_when_removed() {
        let base = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent");
        std::fs::create_dir_all(&base).unwrap();
        let data_root = base.join(format!("ha-ctx-ov-{}", uuid::Uuid::new_v4().simple()));
        let builtin_dir = data_root.join("skills").join("web-search");
        let override_dir = data_root.join("overrides").join("skills").join("web-search");
        std::fs::create_dir_all(&builtin_dir).unwrap();
        std::fs::write(
            builtin_dir.join("SKILL.md"),
            "---\ndescription: builtin search\n---\nbuiltin\n",
        )
        .unwrap();

        // No override yet -> picks builtin.
        let s1 = scan_workspace_instructions_from_disk_with_options(Some(&data_root), &[], None);
        let item1 = s1.all_skills.iter().find(|s| s.name == "web-search").unwrap();
        assert_eq!(item1.scope, "humanagent");
        assert_eq!(item1.description, "builtin search");

        // Add global hot override -> overrides builtin and invalidates previous scan stamp.
        std::fs::create_dir_all(&override_dir).unwrap();
        std::fs::write(
            override_dir.join("SKILL.md"),
            "---\ndescription: hot override search v2\n---\noverride\n",
        )
        .unwrap();
        assert!(!is_raw_workspace_scan_fresh(&s1));
        let s2 = scan_workspace_instructions_from_disk_with_options(Some(&data_root), &[], None);
        let item2 = s2.all_skills.iter().find(|s| s.name == "web-search").unwrap();
        assert_eq!(item2.scope, "hot_override");
        assert_eq!(item2.description, "hot override search v2");

        // Verify hot_override obeys routed_skills filtering (KV-cache prefix hygiene).
        let unrouted_prompt = assemble_static_system_prompt_from_scan(
            "worker",
            "BASE",
            &s2,
            Some(&["other-skill"]),
        )
        .unwrap();
        assert!(!unrouted_prompt.contains("hot override search v2"));
        let routed_prompt = assemble_static_system_prompt_from_scan(
            "worker",
            "BASE",
            &s2,
            Some(&["web-search"]),
        )
        .unwrap();
        assert!(routed_prompt.contains("hot override search v2"));

        // Verify project_override lands in `## Workspace Skills` (`project_parts`), never `global_parts`.
        let ws_dir = data_root.join("ws");
        let proj_ov_dir = ws_dir.join(".humanagent").join("overrides").join("skills").join("proj-tip");
        std::fs::create_dir_all(&proj_ov_dir).unwrap();
        std::fs::write(
            proj_ov_dir.join("SKILL.md"),
            "---\ndescription: project override tip\n---\nbody\n",
        )
        .unwrap();
        let s_proj = scan_workspace_instructions_from_disk_with_options(
            Some(&data_root),
            &[],
            ws_dir.to_str(),
        );
        let proj_prompt = assemble_static_system_prompt_from_scan(
            "worker",
            "BASE",
            &s_proj,
            Some(&["web-search"]),
        )
        .unwrap();
        let avail_idx = proj_prompt.find("## Available Skills").expect("Available Skills section");
        let ws_idx = proj_prompt.find("## Workspace Skills").expect("Workspace Skills section");
        assert!(avail_idx < ws_idx, "global Available Skills must precede project Workspace Skills");
        assert!(proj_prompt[ws_idx..].contains("proj-tip"));
        assert!(!proj_prompt[avail_idx..ws_idx].contains("proj-tip"));

        // Remove override -> automatically falls back to builtin.
        std::fs::remove_dir_all(&override_dir).unwrap();
        assert!(!is_raw_workspace_scan_fresh(&s2));
        let s3 = scan_workspace_instructions_from_disk_with_options(Some(&data_root), &[], None);
        let item3 = s3.all_skills.iter().find(|s| s.name == "web-search").unwrap();
        assert_eq!(item3.scope, "humanagent");
        assert_eq!(item3.description, "builtin search");
        let _ = std::fs::remove_dir_all(&data_root);
    }

    #[test]
    fn duplicate_role_workspace_policy_row_fails_closed() {
        let conflict_table = &[
            RoleWorkspaceInstructionPolicyRow {
                role_id: "worker",
                inject_global_agents_md: false,
                inject_project_agents_md: true,
                inject_local_browser_env: true,
                agents_md_max_chars: 16_000,
                filter_global_skills_by_routed: true,
                max_skills: 12,
                inject_mcp_catalog: true,
                max_mcp_servers: 16,
            },
            RoleWorkspaceInstructionPolicyRow {
                role_id: "worker",
                inject_global_agents_md: true,
                inject_project_agents_md: true,
                inject_local_browser_env: true,
                agents_md_max_chars: 8_000,
                filter_global_skills_by_routed: true,
                max_skills: 12,
                inject_mcp_catalog: true,
                max_mcp_servers: 16,
            },
        ];
        let err = lookup_role_workspace_instruction_policy(conflict_table, "worker")
            .expect_err("duplicate role_id rows must fail closed");
        assert!(err.contains("conflict"), "unexpected error: {err}");
    }

    #[test]
    fn local_web_search_strategy_table_covers_all_8_combinations_uniquely() {
        for nn in [false, true] {
            for ego in [false, true] {
                for chrome in [false, true] {
                    let strat = lookup_local_web_search_strategy_rule_in_table(
                        LOCAL_WEB_SEARCH_STRATEGY_TABLE,
                        LocalWebSearchStrategyFacts {
                            has_nn_browser: nn,
                            has_ego_browser: ego,
                            has_system_chrome: chrome,
                        },
                    )
                    .expect("unique match required for every boolean combination")
                    .strategy;
                    let expected = match (nn, ego, chrome) {
                        (true, true, _) => LocalWebSearchStrategy::NnBrowserOverEgo,
                        (true, false, true) => LocalWebSearchStrategy::NnBrowserOverSystemChrome,
                        (true, false, false) => LocalWebSearchStrategy::NnBrowserMissingBackend,
                        (false, true, _) => LocalWebSearchStrategy::EgoBrowserDirect,
                        (false, false, true) => LocalWebSearchStrategy::SystemChromeOrBrowserBridge,
                        (false, false, false) => LocalWebSearchStrategy::NoLocalBrowserFallback,
                    };
                    assert_eq!(strat, expected);
                }
            }
        }
    }

    #[test]
    fn probe_local_browser_capabilities_and_routed_skill_priority_work_together() {
        use std::os::unix::fs::PermissionsExt;

        let tmp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent-tests")
        };
        let base = tmp_root.join(format!("ha-probe-unit-{}", uuid::Uuid::new_v4().simple()));
        let home = base.join("home");
        let path_dir = base.join("bin");
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::fs::create_dir_all(home.join(".nn-node")).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();

        let mk_exec = |p: &std::path::Path| {
            std::fs::write(p, "#!/bin/sh\nexit 0\n").unwrap();
            let mut perms = std::fs::metadata(p).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(p, perms).unwrap();
        };

        let nn_bin = home.join(".local/bin/nn-browser");
        let ego_bin = home.join(".local/bin/ego-browser");
        mk_exec(&nn_bin);
        mk_exec(&ego_bin);
        std::fs::write(
            home.join(".nn-node/nn-browser-ego.json"),
            r#"{"name":"nn-browser-isolated","id":"Profile 3","alias":"iso-search"}"#,
        )
        .unwrap();

        let caps = probe_local_browser_capabilities_with_env(
            Some(&home),
            Some(path_dir.as_os_str()),
        );
        assert_eq!(caps.nn_browser_bin.as_deref(), Some(nn_bin.to_str().unwrap()));
        assert_eq!(caps.ego_browser_bin.as_deref(), Some(ego_bin.to_str().unwrap()));
        assert_eq!(caps.nn_browser_ego_profile_alias.as_deref(), Some("iso-search"));

        let env_block = render_local_browser_env_section(&caps).unwrap();
        assert!(env_block.contains("nn_browser_over_ego"));
        assert!(env_block.contains("iso-search"));
        assert!(env_block.contains(nn_bin.to_str().unwrap()));

        // Verify worker filters global skills by routed skills, skips Global AGENTS.md & browser env,
        // and exposes skill paths for lazy read_file loading.
        let mut all_skills = Vec::new();
        for i in 0..40 {
            all_skills.push(SkillSummaryItem {
                name: format!("aa-filler-{i:02}"),
                scope: "global".into(),
                description: "filler".into(),
                path: format!("/tmp/filler-{i:02}/SKILL.md"),
                tokens: 5,
                disable_model_invocation: false,
                user_invocable: true,
            });
        }
        for name in ["internal-tools", "web-search", "qqbot-channel"] {
            all_skills.push(SkillSummaryItem {
                name: name.into(),
                scope: "humanagent".into(),
                description: format!("{name} skill"),
                path: format!("/tmp/{name}/SKILL.md"),
                tokens: 5,
                disable_model_invocation: false,
                user_invocable: true,
            });
        }
        let scan = RawWorkspaceInstructionsScan {
            tracked_stamps: vec![],
            global_agents: Some(("/tmp/global/AGENTS.md".into(), "GLOBAL_ONLY_MARKER".into())),
            project_agents: None,
            all_skills,
            local_browser_caps: caps,
            mcp_servers: vec![],
        };
        let bd = inspect_workspace_instructions_from_scan(
            ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
            "worker",
            &scan,
            Some(&["internal-tools", "web-search"]),
        )
        .unwrap();
        let names: Vec<&str> = bd.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["internal-tools", "web-search"]);
        assert!(bd.agents_md.is_empty(), "worker must skip Global AGENTS.md");
        assert!(bd.local_browser_env.is_none(), "worker static context must omit browser env");

        let prompt = assemble_static_system_prompt_from_scan(
            "worker",
            "Worker Header",
            &scan,
            Some(&["internal-tools", "web-search"]),
        )
        .unwrap();
        assert!(!prompt.contains("GLOBAL_ONLY_MARKER"));
        assert!(prompt.contains("/tmp/web-search/SKILL.md"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn skill_scope_admission_table_covers_all_32_combinations_uniquely() {
        for scope_kind in [
            SkillScopeKind::Workspace,
            SkillScopeKind::Humanagent,
            SkillScopeKind::Global,
            SkillScopeKind::Other,
        ] {
            for disable_model_invocation in [false, true] {
                for has_routed in [false, true] {
                    for in_routed in [false, true] {
                        for filter_global in [false, true] {
                            let decision = evaluate_skill_scope_admission(
                                SKILL_SCOPE_ADMISSION_TABLE,
                                SkillScopeAdmissionFacts {
                                    scope_kind,
                                    disable_model_invocation,
                                    has_routed_skills: has_routed,
                                    in_routed_skills: in_routed,
                                    filter_global_skills_by_routed: filter_global,
                                },
                            )
                            .expect("unique match required for every boolean combination");
                            let expected = if disable_model_invocation {
                                SkillAdmissionDecision::Drop
                            } else {
                                match (scope_kind, has_routed, in_routed, filter_global) {
                                    (SkillScopeKind::Workspace, _, true, _)
                                    | (SkillScopeKind::Other, _, true, _) => {
                                        SkillAdmissionDecision::AdmitRoutedPriority
                                    }
                                    (SkillScopeKind::Workspace, _, false, _)
                                    | (SkillScopeKind::Other, _, false, _) => {
                                        SkillAdmissionDecision::AdmitStandard
                                    }
                                    (SkillScopeKind::Humanagent, true, true, _) => {
                                        SkillAdmissionDecision::AdmitRoutedPriority
                                    }
                                    (SkillScopeKind::Humanagent, true, false, _) => {
                                        SkillAdmissionDecision::Drop
                                    }
                                    (SkillScopeKind::Humanagent, false, _, _) => {
                                        SkillAdmissionDecision::AdmitStandard
                                    }
                                    (SkillScopeKind::Global, true, true, _) => {
                                        SkillAdmissionDecision::AdmitRoutedPriority
                                    }
                                    (SkillScopeKind::Global, true, false, true) => {
                                        SkillAdmissionDecision::Drop
                                    }
                                    (SkillScopeKind::Global, true, false, false)
                                    | (SkillScopeKind::Global, false, _, _) => {
                                        SkillAdmissionDecision::AdmitStandard
                                    }
                                }
                            };
                            assert_eq!(decision, expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn browser_strategy_and_static_prompt_chips_inspect_cleanly_and_honor_cold_slot_table_swap() {
        use pipeline_runtime::ontology::{CompositeChip, Effect};

        let bs_insp = s5_local_browser_strategy_plan().inspect();
        assert_eq!(bs_insp.graph.id, "S5LocalBrowserStrategyPlan");
        assert_eq!(
            bs_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["AdjudicateLocalBrowserStrategy", "RenderLocalBrowserEnvSection"]
        );
        assert!(bs_insp.execution.iter().all(|s| s.effect == Some(Effect::Pure)));
        pipeline_runtime::graph_topology(&bs_insp.graph).unwrap();

        let sp_insp = s5_static_system_prompt_plan().inspect();
        assert_eq!(sp_insp.graph.id, "S5StaticSystemPromptPlan");
        assert_eq!(
            sp_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "SelectRoleWorkspaceBreakdown",
                "ResolveLocalBrowserEnv",
                "RenderStaticSystemPromptBlocks",
            ]
        );
        assert!(sp_insp.execution.iter().all(|s| s.effect == Some(Effect::Pure)));
        pipeline_runtime::graph_topology(&sp_insp.graph).unwrap();

        for row in ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE {
            assert!(
                !row.inject_global_agents_md && !row.inject_local_browser_env,
                "role `{}` policy must not statically inject Global AGENTS.md or browser env",
                row.role_id
            );
        }

        static CUSTOM_ROWS_WITH_BROWSER: &[RoleWorkspaceInstructionPolicyRow] = &[
            RoleWorkspaceInstructionPolicyRow {
                role_id: "explicit",
                inject_global_agents_md: false,
                inject_project_agents_md: false,
                inject_local_browser_env: true,
                agents_md_max_chars: 0,
                filter_global_skills_by_routed: true,
                max_skills: 8,
                inject_mcp_catalog: false,
                max_mcp_servers: 0,
            },
        ];
        static SWAPPED_RULES: &[LocalWebSearchStrategyRule] = &[LocalWebSearchStrategyRule {
            has_nn_browser: None,
            has_ego_browser: None,
            has_system_chrome: None,
            strategy: LocalWebSearchStrategy::NnBrowserOverEgo,
            strategy_id: "swapped_cold_slot_strategy",
            guidance: "SWAPPED_COLD_SLOT_GUIDANCE_MARKER",
        }];
        let custom_table = WorkspaceInstructionPolicyTable {
            rows: CUSTOM_ROWS_WITH_BROWSER,
            skill_admission_rows: SKILL_SCOPE_ADMISSION_TABLE,
            browser_strategy_table: LocalBrowserStrategyTable {
                strategy_rows: SWAPPED_RULES,
            },
        };
        let scan = RawWorkspaceInstructionsScan::default();
        let prompt = s5_static_system_prompt_plan()
            .run(
                &custom_table,
                StaticPromptAssembleRequest {
                    role_id: "explicit",
                    role_prompt: "Explicit Role",
                    raw_scan: &scan,
                    routed_skills: Some(&["internal-tools"]),
                },
            )
            .unwrap();
        assert!(prompt.contains("swapped_cold_slot_strategy"));
        assert!(prompt.contains("SWAPPED_COLD_SLOT_GUIDANCE_MARKER"));
    }

    #[test]
    fn turn_telemetry_nudge_table_escalates_progressively_and_respects_active_subagents() {
        let mk_snap = |role_class, step_index, turn_elapsed_secs, active_subagents| {
            TurnTelemetrySnapshot {
                turn_count: 2,
                step_index,
                tool_calls_used: step_index * 2,
                turn_elapsed_secs,
                active_subagents,
                role_class,
                role_label: match role_class {
                    TelemetryRoleClass::Implicit => "implicit",
                    TelemetryRoleClass::UserFacing => "explicit",
                    TelemetryRoleClass::Leaf => "worker",
                },
                now_iso: "2026-12-20T04:50:12Z",
            }
        };

        // Implicit: steps 1..=9 under 180s emit pure telemetry without any nudge.
        for step in [1, 5, 9] {
            let snap = mk_snap(TelemetryRoleClass::Implicit, step, 179, 0);
            assert!(evaluate_turn_telemetry_nudge(&snap).is_none());
            let msg = build_turn_telemetry_tail_message(&snap);
            assert!(msg.content.starts_with("<turn-telemetry>\n"));
            assert!(msg.content.ends_with("\n</turn-telemetry>"));
            assert!(!msg.content.contains("signal="));
        }

        // Implicit progressive escalation by step count.
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, 10, 30, 0))
                .map(|r| r.signal_code),
            Some("soft_fanout_check_l1")
        );
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, 18, 30, 0))
                .map(|r| r.signal_code),
            Some("soft_fanout_check_l2")
        );
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, 30, 30, 0))
                .map(|r| r.signal_code),
            Some("soft_fanout_check_l3")
        );

        // Implicit progressive escalation by elapsed duration.
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, 3, 180, 0))
                .map(|r| r.signal_code),
            Some("soft_fanout_check_l1")
        );
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, 3, 360, 0))
                .map(|r| r.signal_code),
            Some("soft_fanout_check_l2")
        );
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, 3, 600, 0))
                .map(|r| r.signal_code),
            Some("soft_fanout_check_l3")
        );

        // Active subagents suppress fanout nudges at every tier.
        for (step, secs) in [(10, 180), (18, 360), (30, 600)] {
            assert!(
                evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, step, secs, 1))
                    .is_none()
            );
        }

        // User-facing (explicit / ceo) progressive escalation.
        assert!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::UserFacing, 9, 179, 0))
                .is_none()
        );
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::UserFacing, 10, 20, 0))
                .map(|r| r.signal_code),
            Some("soft_handoff_check_l1")
        );
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::UserFacing, 20, 20, 0))
                .map(|r| r.signal_code),
            Some("soft_handoff_check_l2")
        );
        assert!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::UserFacing, 25, 600, 1))
                .is_none()
        );

        // Leaf (worker) only triggers at >= 25 steps / >= 600s.
        assert!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Leaf, 15, 300, 0)).is_none()
        );
        let leaf_snap = mk_snap(TelemetryRoleClass::Leaf, 25, 120, 0);
        assert_eq!(
            evaluate_turn_telemetry_nudge(&leaf_snap).map(|r| r.signal_code),
            Some("soft_progress_check_l1")
        );
        let leaf_msg = build_turn_telemetry_tail_message(&leaf_snap);
        assert!(leaf_msg.content.contains("signal=soft_progress_check_l1"));
    }

    #[test]
    fn skill_frontmatter_disable_model_invocation_excludes_from_static_prompt() {
        let base = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("skill-invoc-wb-{}", uuid::Uuid::new_v4().simple()));
        let skill_dir = base.join(".agents").join("skills").join("manual-only-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: manual-only-skill\ndescription: Manual only skill\ndisable-model-invocation: true\nuser-invocable: true\n---\n\n# Manual Only\nRun only when user types /manual-only-skill.\n",
        )
        .unwrap();

        let raw = scan_workspace_instructions_from_disk(Some(&base.display().to_string()));
        let prompt = assemble_static_system_prompt_from_scan(
            "explicit",
            "Explicit Header",
            &raw,
            None,
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&base);
        assert!(
            !prompt.contains("manual-only-skill"),
            "skill with disable-model-invocation: true must not be injected into static prompt:\n{prompt}"
        );

        let inv_false = parse_skill_frontmatter_metadata(
            "---\nname: s1\ndescription: d1\nallow-implicit-invocation: false\n---\n",
        );
        assert!(inv_false.disable_model_invocation);
        assert!(inv_false.user_invocable);

        let trig_only = parse_skill_frontmatter_metadata(
            "---\nname: s2\ndescription: d2\nuser-triggered-only: true\nuser-invocable: false\n---\n",
        );
        assert!(trig_only.disable_model_invocation);
        assert!(!trig_only.user_invocable);

        let triggered = extract_user_triggered_skills(
            &raw.all_skills,
            &[
                "看 /Volumes/extension/code/humanagent 这个路径",
                "斜杠 /manual-only-skill 不再触发 skill",
                "请用 $manual-only-skill 帮我检查一下",
                "也可以用 $manual-only-skill，再试试 /compact",
            ],
        );
        assert_eq!(triggered.len(), 1);
        assert_eq!(triggered[0].name, "manual-only-skill");

        let non_invocable = vec![SkillSummaryItem {
            name: "hidden-bg".into(),
            scope: "workspace".into(),
            description: "bg".into(),
            path: "/tmp/hidden-bg/SKILL.md".into(),
            tokens: 4,
            disable_model_invocation: true,
            user_invocable: false,
        }];
        assert!(extract_user_triggered_skills(&non_invocable, &["$hidden-bg"]).is_empty());
    }

    #[test]
    fn dollar_only_skill_trigger_ignores_slash_and_matches_dollar_skills() {
        let skills = vec![SkillSummaryItem {
            name: "manual-only-skill".into(),
            scope: "workspace".into(),
            description: "manual".into(),
            path: "/tmp/manual-only-skill/SKILL.md".into(),
            tokens: 4,
            disable_model_invocation: true,
            user_invocable: true,
        }];
        assert!(
            extract_user_triggered_skills(&skills, &["/manual-only-skill 帮我检查"]).is_empty(),
            "slash prefix must be reserved for built-in commands and never trigger skills"
        );
        let matched = extract_user_triggered_skills(&skills, &["帮我用 $manual-only-skill 检查一下"]);
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].name, "manual-only-skill");
    }
