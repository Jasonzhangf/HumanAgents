use super::*;


    fn mk_entry(
        id: &str,
        parent: Option<&str>,
        status: TaskStatus,
        sub_role: Option<SubagentRole>,
        col: ProjectCenterBoardColumn,
    ) -> ProjectCenterTaskEntry {
        let mut snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": id,
            "title": format!("Task {id}"),
            "directive": "implement slice",
            "ownerEpoch": 1,
            "status": "running",
            "turnCount": 1,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T01:00:00Z",
        }))
        .unwrap();
        snap.project_id = Some("p1".into());
        snap.parent_task_id = parent.map(ToString::to_string);
        snap.agent_key = Some("p1:implicit".into());
        snap.current_owner = Some("p1:implicit".into());
        snap.creator_id = Some("p1:explicit".into());
        snap.status = status;
        snap.subagent_role = sub_role;
        ProjectCenterTaskEntry {
            snapshot: snap,
            runtime_status: if status == TaskStatus::Running {
                AgentRuntimeStatus::Busy
            } else {
                AgentRuntimeStatus::Idle
            },
            semantic_stage: "执行中".into(),
            waiting_on_timer: false,
            waiting_on_managed_exec: false,
            running_managed_exec_count: 0,
            provider_id: Some("fake".into()),
            model: Some("gpt-5".into()),
            total_tokens: 42,
            live_stats: ha_types::TaskLiveStats::default(),
            last_step_label: Some("editing".into()),
            last_activity_at: "2026-12-15T01:00:00Z".into(),
            available_operations: Vec::new(),
            awaits_review: col == ProjectCenterBoardColumn::PendingReview,
            center_column: col,
            inference_paused: false,
            approver_live: Some(true),
            approver_paused: false,
        }
    }

    #[test]
    fn all_four_s11_project_center_chips_inspect_and_share_single_pass_topology() {
        for (id, insp) in [
            ("S11ProjectOverview", s11_project_overview().inspect()),
            ("S11ProjectBoard", s11_project_board().inspect()),
            ("S11MemberDualStatus", s11_member_dual_status().inspect()),
            ("S11ExecutionGraph", s11_execution_graph().inspect()),
        ] {
            assert_eq!(insp.graph.id, id);
            assert!(insp.execution.iter().all(|s| s.effect == Some(Effect::Pure)));
            pipeline_runtime::graph_topology(&insp.graph).unwrap();
        }

        let root = mk_entry(
            "root-1",
            None,
            TaskStatus::Running,
            None,
            ProjectCenterBoardColumn::InProgress,
        );
        let mut worker = mk_entry(
            "worker-1",
            Some("root-1"),
            TaskStatus::Succeeded,
            Some(SubagentRole::Worker),
            ProjectCenterBoardColumn::Done,
        );
        worker.snapshot.delivery_outcome = Some(DeliveryOutcome::VerifiedDelivered);

        let active_set: HashSet<String> = ["root-1".to_string()].into_iter().collect();
        let live_map: HashMap<String, bool> = [
            ("p1:explicit".to_string(), true),
            ("p1:implicit".to_string(), true),
        ]
        .into_iter()
        .collect();

        let mut ctx = ProjectCenterReadContext::new(
            "p1".into(),
            "Project One".into(),
            "p1:explicit".into(),
            None,
            false,
            12,
            0,
            50,
            0,
            12,
            active_set,
            live_map,
            vec![root, worker],
            Vec::new(),
            Some(("Goal A".into(), "REQUIREMENTS.md".into())),
        );
        let visible = ctx.visible_deliverable_targets(true, true);
        assert!(visible.iter().any(|(id, _)| id == "worker-1"));
        ctx.deliverables_by_task_id
            .insert("worker-1".into(), (Some("# Report".into()), true));

        let ov = s11_project_overview()
            .run(
                &ctx,
                ProjectOverviewRequest {
                    include_overview: true,
                },
            )
            .unwrap();
        let ov_val = ov.overview.as_ref().unwrap();
        assert_eq!(ov_val["goal"]["title"], "Goal A");
        assert_eq!(ov_val["kpis"]["inProgress"], 1);
        let exec_now = ov_val["executingNow"].as_array().unwrap();
        assert_eq!(exec_now.len(), 1);
        assert_eq!(exec_now[0]["isRuntimeBusy"], true);
        assert_eq!(exec_now[0]["lastActivityAt"], "2026-12-15T01:00:00Z");
        let work_goals = ov_val["workGoals"].as_array().unwrap();
        assert_eq!(work_goals.len(), 1);
        assert_eq!(work_goals[0]["hasBusyNode"], true);
        assert_eq!(work_goals[0]["lastActivityAt"], "2026-12-15T01:00:00Z");
        let rbp = ov_val["tieredOverview"]["runningByProject"].as_array().unwrap();
        assert_eq!(rbp.len(), 1);
        assert_eq!(rbp[0]["hasBusyNode"], true);
        assert_eq!(rbp[0]["lastActivityAt"], "2026-12-15T01:00:00Z");
        assert_eq!(rbp[0]["activeTasks"][0]["isRuntimeBusy"], true);
        assert_eq!(rbp[0]["activeTasks"][0]["lastActivityAt"], "2026-12-15T01:00:00Z");
        let board = s11_project_board()
            .run(&ctx, ProjectBoardRequest { include_board: true })
            .unwrap();
        assert_eq!(board.board.as_ref().unwrap()["counts"]["all"], 2);

        let mem = s11_member_dual_status()
            .run(&ctx, ProjectMemberStatusRequest::default())
            .unwrap();
        assert_eq!(mem.members["management"].as_array().unwrap().len(), 2);
        assert_eq!(mem.members["execution"].as_array().unwrap().len(), 1);

        let gr = s11_execution_graph()
            .run(
                &ctx,
                ProjectExecutionGraphRequest {
                    include_full_graph: true,
                    boot_check: false,
                },
            )
            .unwrap();
        let graph = gr.graph.unwrap();
        assert_eq!(graph["nodes"].as_array().unwrap().len(), 2);
        assert_eq!(graph["edges"].as_array().unwrap().len(), 1);
        assert_eq!(graph["trees"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn overview_retires_superseded_failed_reviewer_and_projects_live_parent_progress() {
        let mut root = mk_entry(
            "root-lead",
            None,
            TaskStatus::Running,
            None,
            ProjectCenterBoardColumn::InProgress,
        );
        root.snapshot.title = "Leader task".into();
        root.runtime_status = AgentRuntimeStatus::Busy;
        root.last_activity_at = "2026-12-16T08:05:00Z".into();

        // Older failed Reviewer-R2 under root-lead (created first)
        let mut r2_failed = mk_entry(
            "rev-r2",
            Some("root-lead"),
            TaskStatus::Failed,
            Some(SubagentRole::Reviewer),
            ProjectCenterBoardColumn::Done,
        );
        r2_failed.snapshot.title = "Reviewer-R2".into();
        r2_failed.snapshot.created_at = "2026-12-16T07:50:00Z".into();

        // Newer running Reviewer-R3 under root-lead -> supersedes rev-r2!
        let mut r3_running = mk_entry(
            "rev-r3",
            Some("root-lead"),
            TaskStatus::Running,
            Some(SubagentRole::Reviewer),
            ProjectCenterBoardColumn::InProgress,
        );
        r3_running.snapshot.title = "Reviewer-R3".into();
        r3_running.snapshot.created_at = "2026-12-16T08:00:00Z".into();

        // Unsuperseded failed worker under running root-lead -> stays visible with live parent progress!
        let mut w_failed = mk_entry(
            "worker-err",
            Some("root-lead"),
            TaskStatus::Failed,
            Some(SubagentRole::Worker),
            ProjectCenterBoardColumn::Done,
        );
        w_failed.snapshot.title = "Worker slice".into();
        w_failed.snapshot.created_at = "2026-12-16T07:55:00Z".into();

        let active_set = HashSet::from(["root-lead".to_string(), "rev-r3".to_string()]);
        let live_map = HashMap::from([("p1:implicit".to_string(), true)]);
        let ctx = ProjectCenterReadContext::new(
            "p1".into(),
            "Project One".into(),
            "p1:explicit".into(),
            None,
            false,
            1,
            0,
            50,
            0,
            1,
            active_set,
            live_map,
            vec![root, r2_failed, r3_running, w_failed],
            Vec::new(),
            None,
        );
        let ov = s11_project_overview()
            .run(
                &ctx,
                ProjectOverviewRequest {
                    include_overview: true,
                },
            )
            .unwrap()
            .overview
            .unwrap();
        let urgent = ov["tieredOverview"]["urgent"].as_array().unwrap();
        assert!(
            !urgent.iter().any(|u| u["sourceTaskId"] == "rev-r2"),
            "superseded failed Reviewer-R2 must be retired from urgent list: {urgent:?}"
        );
        let worker_urgent = urgent
            .iter()
            .find(|u| u["sourceTaskId"] == "worker-err")
            .expect("unsuperseded failed worker should appear with live parent progress");
        assert_eq!(worker_urgent["internalProgress"]["state"], "in_progress");
        assert_eq!(
            worker_urgent["internalProgress"]["lastActivityAt"],
            "2026-12-16T08:05:00Z"
        );
    }

    #[test]
    fn overview_exposes_project_task_hierarchy_and_interactive_agent_labels() {
        let mut root = mk_entry(
            "root-1",
            None,
            TaskStatus::Waiting,
            None,
            ProjectCenterBoardColumn::Pending,
        );
        root.snapshot.title = "主任务：单入口门户构建".into();
        root.snapshot.current_owner = Some("p1:explicit".into());

        let mut child_review = mk_entry(
            "child-rev-1",
            Some("root-1"),
            TaskStatus::ReadyForReview,
            Some(SubagentRole::Worker),
            ProjectCenterBoardColumn::PendingReview,
        );
        child_review.snapshot.title = "**背景**：等待最终验收日志完整落盘".into();
        child_review.snapshot.agent_key = Some("p1:explicit".into());
        child_review.snapshot.current_owner = Some("p1:explicit".into());

        let ctx = ProjectCenterReadContext::new(
            "global".into(),
            "全局 (CEO)".into(),
            "global:ceo".into(),
            None,
            false,
            1,
            0,
            50,
            0,
            1,
            HashSet::new(),
            HashMap::from([("p1:explicit".into(), false)]),
            vec![root, child_review],
            Vec::new(),
            None,
        )
        .with_scope_metadata(
            "local".into(),
            HashMap::from([("p1".into(), "Jetson".into())]),
            Vec::new(),
            1,
        );

        let ov = s11_project_overview()
            .run(
                &ctx,
                ProjectOverviewRequest {
                    include_overview: true,
                },
            )
            .unwrap()
            .overview
            .unwrap();
        let urgent = ov["tieredOverview"]["urgent"].as_array().unwrap();
        let item = urgent
            .iter()
            .find(|u| u["sourceTaskId"] == "child-rev-1")
            .expect("ready_for_review item must appear in urgent list");
        assert_eq!(item["sourceProjectName"], "Jetson");
        assert_eq!(item["rootTaskId"], "root-1");
        assert_eq!(item["rootTaskTitle"], "主任务：单入口门户构建");
        assert_eq!(item["parentTaskId"], "root-1");
        assert_eq!(item["displayTitle"], "背景：等待最终验收日志完整落盘");
        let actor_label = item["internalProgress"]["actorLabel"].as_str().unwrap();
        assert_eq!(actor_label, "Jetson · 交互 Agent");
        let handler_label = item["actionGuidance"]["handlerLabel"].as_str().unwrap();
        assert!(handler_label.contains("交互 Agent"), "{handler_label}");
        assert!(!handler_label.contains("显式"), "{handler_label}");
    }
