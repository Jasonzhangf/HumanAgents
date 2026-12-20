    use super::*;
    use ha_types::{default_implicit_agent_for_project, TicketStatus};

    fn mk_task(id: &str, proj: &str, agent: &str, status: TaskStatus) -> TaskSnapshot {
        let stage = if status == TaskStatus::ReadyForReview {
            TaskStage::ReadyForReview
        } else {
            TaskStage::Executing
        };
        serde_json::from_value(json!({
            "taskId": id,
            "title": format!("Task {id}"),
            "directive": "run",
            "projectId": proj,
            "creatorId": "user",
            "agentKey": agent,
            "currentOwner": agent,
            "ownerEpoch": 1,
            "status": status,
            "stage": stage,
            "createdAt": "2026-12-15T18:00:00Z",
            "updatedAt": "2026-12-15T18:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn inspect_and_wiring_match_for_s7_watchdog_anomaly_repair_plan() {
        let insp = s7_watchdog_anomaly_repair_plan().inspect();
        assert_eq!(insp.graph.id, "S7WatchdogAnomalyRepairPlan");
        assert_eq!(
            insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            [
                "FoldOrphanAndAbnormalChildAlerts",
                "FoldSettledChildWavePlans",
                "FoldReadyForReviewWakePlans",
                "FoldTicketHolderWatchdogPlans",
            ]
        );
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
    }

    #[test]
    fn single_pass_watchdog_repair_folds_orphans_waves_reviews_and_ticket_holders() {
        let exp = default_explicit_agent_for_project("proj-a");
        let imp = default_implicit_agent_for_project("proj-a");
        let now_ts = DateTime::parse_from_rfc3339("2026-12-15T18:05:00Z")
            .unwrap()
            .timestamp();

        let orphan = mk_task("t-orphan", "proj-a", &imp, TaskStatus::Running);
        let parent = mk_task("t-parent", "proj-a", &exp, TaskStatus::Created);
        let mut child_ok = mk_task("t-child-ok", "proj-a", &imp, TaskStatus::Succeeded);
        child_ok.parent_task_id = Some("t-parent".into());
        let rev_task = mk_task("t-rev", "proj-a", &exp, TaskStatus::ReadyForReview);

        let tasks: HashMap<String, TaskSnapshot> = [orphan, parent, child_ok, rev_task]
            .into_iter()
            .map(|t| (t.task_id.clone(), t))
            .collect();
        let active = HashSet::new();
        let queue = Vec::new();
        let woken = HashMap::new();
        let reg: HashSet<String> = [exp.clone(), imp.clone(), DEFAULT_CEO_AGENT_KEY.into()]
            .into_iter()
            .collect();
        let empty_set = HashSet::new();

        let tkt: TicketRecord = serde_json::from_value(json!({
            "ticketId": "tkt-1",
            "projectId": "proj-a",
            "kind": "work",
            "title": "Unattended work",
            "description": "desc",
            "status": TicketStatus::Open,
            "assigneeAgentKey": exp,
            "fromAgentKey": DEFAULT_CEO_AGENT_KEY,
            "createdAt": "2026-12-15T17:00:00Z",
            "updatedAt": "2026-12-15T17:00:00Z"
        }))
        .unwrap();
        let tickets = vec![tkt];

        let is_shared = |_: &TaskSnapshot| false;
        let fallback_hub = |_: &TaskSnapshot| exp.clone();
        let ctx = WatchdogRepairContext {
            tasks: &tasks,
            active: &active,
            queue: &queue,
            patrol_woken_parents: &woken,
            registered_agents: &reg,
            auto_dispatch_enabled_projects: &empty_set,
            startup_gate_paused: false,
            paused_agents: &empty_set,
            paused_projects: &empty_set,
            default_provider_id: None,
            default_provider_circuit_open: false,
            all_tickets: &tickets,
            is_shared_main_session: &is_shared,
            resolve_fallback_explicit_hub: &fallback_hub,
        };

        let out = s7_watchdog_anomaly_repair_plan()
            .run(
                &ctx,
                WatchdogRepairPlanRequest {
                    now_epoch_secs: now_ts,
                    include_ticket_holders: true,
                },
            )
            .expect("watchdog plan ok")
            .0;

        assert_eq!(out.orphan_anomalies.len(), 1);
        assert_eq!(out.orphan_anomalies[0].task_id, "t-orphan");
        assert_eq!(out.full_parent_wave_wakes.len(), 1);
        assert_eq!(out.full_parent_wave_wakes[0].parent_task_id, "t-parent");
        assert_eq!(out.ready_for_review_wakes.len(), 1);
        assert_eq!(out.ready_for_review_wakes[0].task_id, "t-rev");
        assert_eq!(out.ready_for_review_wakes[0].next_attempt, 1);
        assert_eq!(out.ready_for_review_wakes[0].delivery_event_id, "review:t-rev:1:1");
        assert_eq!(out.holder_wake_batches.len(), 1);
        assert_eq!(out.holder_wake_batches[0].holder, exp);
    }

    #[test]
    fn ready_for_review_retry_policy_respects_busy_cooldown_and_max_attempts() {
        use crate::fsm::{format_review_wakeup_marker, MAX_REVIEW_WAKEUP_ATTEMPTS};

        let exp = "proj-a:explicit".to_string();
        let imp = default_implicit_agent_for_project("proj-a");
        let mut t_rev = mk_task("t-rev", "proj-a", &imp, TaskStatus::ReadyForReview);
        t_rev.current_owner = Some(exp.clone());
        let mut t_exp = mk_task("t-exp-main", "proj-a", &exp, TaskStatus::Succeeded);
        t_exp.stage = Some(TaskStage::Closed);
        let mut tasks = HashMap::new();
        tasks.insert(t_rev.task_id.clone(), t_rev);
        tasks.insert(t_exp.task_id.clone(), t_exp);

        let now_ts = DateTime::parse_from_rfc3339("2026-12-15T18:10:00Z")
            .unwrap()
            .timestamp();
        let reg: HashSet<String> = [exp.clone(), imp, DEFAULT_CEO_AGENT_KEY.into()]
            .into_iter()
            .collect();
        let empty_set = HashSet::new();
        let is_shared = |_: &TaskSnapshot| false;
        let fallback_hub = |_: &TaskSnapshot| exp.clone();

        let run_with = |active: &HashSet<String>, woken: &HashMap<String, String>, ts: i64| {
            let queue = Vec::new();
            let tickets = Vec::new();
            let ctx = WatchdogRepairContext {
                tasks: &tasks,
                active,
                queue: &queue,
                patrol_woken_parents: woken,
                registered_agents: &reg,
                auto_dispatch_enabled_projects: &empty_set,
                startup_gate_paused: false,
                paused_agents: &empty_set,
                paused_projects: &empty_set,
                default_provider_id: None,
                default_provider_circuit_open: false,
                all_tickets: &tickets,
                is_shared_main_session: &is_shared,
                resolve_fallback_explicit_hub: &fallback_hub,
            };
            let wakes = s7_watchdog_anomaly_repair_plan()
                .run(
                    &ctx,
                    WatchdogRepairPlanRequest {
                        now_epoch_secs: ts,
                        include_ticket_holders: false,
                    },
                )
                .unwrap()
                .0
                .ready_for_review_wakes;
            wakes
        };

        // 1. When target owner is busy, skip without consuming an attempt.
        let busy_active = HashSet::from(["t-exp-main".to_string()]);
        assert!(run_with(&busy_active, &HashMap::new(), now_ts).is_empty());

        // 2. When target owner is idle and never woken, attempt 1 fires.
        let w1 = run_with(&empty_set, &HashMap::new(), now_ts);
        assert_eq!(w1.len(), 1);
        assert_eq!(w1[0].next_attempt, 1);
        assert_eq!(w1[0].delivery_event_id, "review:t-rev:1:1");

        // 3. Within cooldown (< 180s), skip (idempotent).
        let mut woken = HashMap::from([(
            "review:t-rev:1".to_string(),
            format_review_wakeup_marker(1, now_ts),
        )]);
        assert!(run_with(&empty_set, &woken, now_ts + 60).is_empty());

        // 4. After cooldown (>= 180s), attempt 2 fires.
        let w2 = run_with(&empty_set, &woken, now_ts + 200);
        assert_eq!(w2.len(), 1);
        assert_eq!(w2[0].next_attempt, 2);
        assert_eq!(w2[0].delivery_event_id, "review:t-rev:1:2");

        // 5. At max attempts (3), bounded stop.
        woken.insert(
            "review:t-rev:1".to_string(),
            format_review_wakeup_marker(MAX_REVIEW_WAKEUP_ATTEMPTS, now_ts),
        );
        assert!(run_with(&empty_set, &woken, now_ts + 1000).is_empty());
    }

    #[test]
    fn child_wave_reports_delta_only_and_watchdog_prunes_orphan_children_without_alerts() {
        let exp = default_explicit_agent_for_project("proj-a");
        let imp = default_implicit_agent_for_project("proj-a");
        let now_ts = DateTime::parse_from_rfc3339("2026-12-15T18:05:00Z")
            .unwrap()
            .timestamp();

        let parent = mk_task("t-parent", "proj-a", &imp, TaskStatus::Created);
        let mut child_w1 = mk_task("c-w1", "proj-a", &imp, TaskStatus::Succeeded);
        child_w1.parent_task_id = Some("t-parent".into());
        child_w1.turn_count = 1;

        let mut child_w2 = mk_task("c-w2", "proj-a", &imp, TaskStatus::Succeeded);
        child_w2.parent_task_id = Some("t-parent".into());
        child_w2.turn_count = 1;

        let mut zero_turn_corpse = mk_task("c-corpse", "proj-a", &imp, TaskStatus::Failed);
        zero_turn_corpse.parent_task_id = Some("t-parent".into());
        zero_turn_corpse.depends_on = vec!["up-1".into()];

        let mut missing_parent_child = mk_task("c-gone", "proj-a", &imp, TaskStatus::Succeeded);
        missing_parent_child.parent_task_id = Some("missing-parent".into());
        missing_parent_child.stage = Some(TaskStage::Closed);

        let mut closed_parent = mk_task("t-closed", "proj-a", &imp, TaskStatus::Stopped);
        closed_parent.stage = Some(TaskStage::Closed);
        let mut unsettled_under_closed = mk_task("c-unsettled", "proj-a", &imp, TaskStatus::Running);
        unsettled_under_closed.parent_task_id = Some("t-closed".into());
        unsettled_under_closed.updated_at = "2026-12-15T15:00:00Z".into();

        let tasks: HashMap<String, TaskSnapshot> = [
            parent,
            child_w1,
            child_w2,
            zero_turn_corpse,
            missing_parent_child,
            closed_parent,
            unsettled_under_closed,
        ]
        .into_iter()
        .map(|t| (t.task_id.clone(), t))
        .collect();
        let active = HashSet::new();
        let queue = Vec::new();
        let woken = HashMap::from([("t-parent".to_string(), "c-w1:Succeeded:1".to_string())]);
        let reg: HashSet<String> = [exp.clone(), imp, DEFAULT_CEO_AGENT_KEY.into()]
            .into_iter()
            .collect();
        let empty_set = HashSet::new();
        let tickets = Vec::new();
        let is_shared = |_: &TaskSnapshot| false;
        let fallback_hub = |_: &TaskSnapshot| exp.clone();

        let ctx = WatchdogRepairContext {
            tasks: &tasks,
            active: &active,
            queue: &queue,
            patrol_woken_parents: &woken,
            registered_agents: &reg,
            auto_dispatch_enabled_projects: &empty_set,
            startup_gate_paused: false,
            paused_agents: &empty_set,
            paused_projects: &empty_set,
            default_provider_id: None,
            default_provider_circuit_open: false,
            all_tickets: &tickets,
            is_shared_main_session: &is_shared,
            resolve_fallback_explicit_hub: &fallback_hub,
        };
        let out = s7_watchdog_anomaly_repair_plan()
            .run(
                &ctx,
                WatchdogRepairPlanRequest {
                    now_epoch_secs: now_ts,
                    include_ticket_holders: false,
                },
            )
            .expect("watchdog plan ok")
            .0;

        assert_eq!(
            out.prune_orphan_child_ids,
            vec!["c-corpse", "c-gone", "c-unsettled"]
        );
        assert!(
            out.orphan_anomalies.is_empty(),
            "orphan children must be pruned, not alerted: {:?}",
            out.orphan_anomalies
        );
        assert!(
            out.abnormal_child_alerts.is_empty(),
            "pruned children must not emit abnormal child alerts: {:?}",
            out.abnormal_child_alerts
        );
        assert_eq!(out.full_parent_wave_wakes.len(), 1);
        let wake = &out.full_parent_wave_wakes[0];
        assert_eq!(wake.child_count, 1);
        assert!(wake.continuation_directive.contains("c-w2"));
        assert!(!wake.continuation_directive.contains("c-w1"));
        assert!(!wake.continuation_directive.contains("c-corpse"));
    }

    #[test]
    fn board_monitor_wake_gate_table_is_total_and_blocks_raced_or_ineligible_snapshots() {
        for live in [false, true] {
            for a_or_q in [false, true] {
                for arch_closed in [false, true] {
                    for st_ok in [false, true] {
                        for board_exists in [false, true] {
                            for unseen in [false, true] {
                                let d = evaluate_board_monitor_wake_gate(BoardMonitorWakeGateFacts {
                                    live_snapshot_present: live,
                                    active_or_queued: a_or_q,
                                    archived_or_closed: arch_closed,
                                    status_eligible: st_ok,
                                    board_file_exists: board_exists,
                                    has_unseen_matching: unseen,
                                });
                                let expected = if live
                                    && !a_or_q
                                    && !arch_closed
                                    && st_ok
                                    && board_exists
                                    && unseen
                                {
                                    BoardMonitorWakeGateDecision::WakeMonitor
                                } else {
                                    BoardMonitorWakeGateDecision::Skip
                                };
                                assert_eq!(
                                    d, expected,
                                    "mismatch for ({live},{a_or_q},{arch_closed},{st_ok},{board_exists},{unseen})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
