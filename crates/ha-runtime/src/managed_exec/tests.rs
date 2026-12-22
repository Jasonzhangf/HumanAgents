use super::*;
use super::capture::*;

    use crate::task_lifecycle::CreateTrustLevel;
    use crate::turn_loop::tool_exec::TurnToolState;
    use ha_operators::fsm::{
        resolve_turn_tool_policy, TurnToolPolicyInput, DEFAULT_EXEC_SYNC_GRACE_MS,
        DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS,
    };
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{
        default_explicit_agent_for_project, default_implicit_agent_for_project, ConsoleAgentRole,
        SubagentRole,
    };
    use tokio::sync::watch;

    struct TempExtDir {
        path: PathBuf,
    }

    impl TempExtDir {
        fn new(prefix: &str) -> Self {
            let suffix = format!(
                "{prefix}-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..10]
            );
            let preferred = PathBuf::from("/Volumes/extension/tmp/humanagent").join(&suffix);
            if let Err(err) = std::fs::remove_dir_all(&preferred) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ha-runtime][managed_exec] remove preferred test dir failed: {err}");
                }
            }
            let path = if std::fs::create_dir_all(&preferred).is_ok() {
                preferred
            } else {
                let fallback = std::env::temp_dir()
                    .join("humanagent-managed-exec-tests")
                    .join(&suffix);
                if let Err(err) = std::fs::remove_dir_all(&fallback) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        eprintln!("[ha-runtime][managed_exec] remove fallback test dir failed: {err}");
                    }
                }
                std::fs::create_dir_all(&fallback).expect("create temp test dir");
                fallback
            };
            Self { path }
        }
    }

    impl Drop for TempExtDir {
        fn drop(&mut self) {
            if let Err(err) = std::fs::remove_dir_all(&self.path) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ha-runtime][managed_exec] cleanup temp dir failed: {err}");
                }
            }
        }
    }

    fn setup_runtime_and_task(
        name: &str,
        subagent_role: Option<SubagentRole>,
    ) -> (
        TempExtDir,
        TempExtDir,
        Arc<KernelRuntime>,
        String,
        String,
        String,
    ) {
        let data_tmp = TempExtDir::new(&format!("managed-exec-data-{name}"));
        let ws_tmp = TempExtDir::new(&format!("managed-exec-ws-{name}"));
        std::fs::create_dir_all(ws_tmp.path.join(".git")).expect("create .git marker");

        let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(data_tmp.path.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let outer_seatbelt_blocks_nested = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
            .status()
            .is_ok_and(|st| !st.success());
        if outer_seatbelt_blocks_nested {
            cfg.sandbox.mode = ha_types::SandboxMode::Unrestricted;
            cfg.sandbox.restricted_write_dirs.clear();
            cfg.sandbox.readonly_protected_dirs.clear();
        }
        let rt = KernelRuntime::new(cfg, true);
        if outer_seatbelt_blocks_nested {
            rt.write_state().sandbox_mode = ha_types::SandboxMode::Unrestricted;
        }
        let ws = rt.create_workspace_with_machine(
            "ws-m",
            &ws_tmp.path.display().to_string(),
            None,
            None,
        );
        let project_id = ws.projects[0].id.clone();
        let explicit_key = default_explicit_agent_for_project(&project_id);
        let agent_key = default_implicit_agent_for_project(&project_id);

        let proj = rt
            .create_task(
                TaskCreateInput {
                    title: format!("Managed exec test {name}"),
                    directive: "Run managed command".into(),
                    project_id: Some(project_id),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(agent_key.clone()),
                    agent_key: Some(agent_key.clone()),
                    workspace_cwd: Some(ws_tmp.path.display().to_string()),
                    subagent_role,
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create task");
        let tid = proj.snapshot.task_id;
        rt.store
            .append(
                &rt.store.journal_path(&tid),
                "task.started",
                BTreeMap::from([("note".into(), json!("test start"))]),
            )
            .expect("append task.started");
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&tid) {
            rt.write_state().tasks.insert(tid.clone(), rebuilt);
        }
        (data_tmp, ws_tmp, rt, tid, explicit_key, agent_key)
    }

    fn worker_policy() -> ha_operators::fsm::TurnToolPolicy {
        resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: Some(SubagentRole::Worker),
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
            project_has_inflight_execution: false,
        })
    }

    fn mk_turn_state() -> TurnToolState {
        TurnToolState {
            inbox: Default::default(),
            messages: Vec::new(),
            turn_file_changes: Vec::new(),
            turn_tool_calls_used: 0,
            turn_tool_trace: Vec::new(),
            progress: Vec::new(),
            last_failed_tool: None,
            consecutive_tool_failures: 0,
            consumed_journal_len: 0,
            checkpoint_count: 1,
            seen_goal_patch_seq: 0,
            folded_goal_patch_seq: 0,
        }
    }

    fn mk_call(id: &str, name: &str, arguments: BTreeMap<String, Value>) -> ToolCall {
        ToolCall {
            call_id: id.into(),
            name: name.into(),
            arguments,
        }
    }

    async fn wait_until<F>(mut pred: F) -> bool
    where
        F: FnMut() -> bool,
    {
        for _ in 0..80 {
            if pred() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn single_track_exec_fast_sync_vs_lossless_auto_detach_and_poll_spin_guard() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("single-track-auto", Some(SubagentRole::Worker));
        assert_eq!(rt.exec_sync_grace_ms(), DEFAULT_EXEC_SYNC_GRACE_MS);
        rt.exec_sync_grace_ms.store(150, Ordering::Relaxed);

        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);

        let fast_out = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                vec![mk_call(
                    "c-fast",
                    "exec_command",
                    BTreeMap::from([("command".into(), json!("echo fast-inline-ok"))]),
                )],
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        let fast_msg = fast_out
            .state
            .messages
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c-fast"))
            .expect("fast result");
        assert!(fast_msg.content.contains("fast-inline-ok"));
        assert!(!fast_msg.content.contains("\"managed\": true"));
        assert!(
            rt.list_managed_exec_jobs(Some(&tid)).is_empty(),
            "fast command within grace window must create zero ManagedExecJob records"
        );

        let slow_out = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                vec![mk_call(
                    "c-auto-detach",
                    "exec_command",
                    BTreeMap::from([(
                        "command".into(),
                        json!("echo phase1-head && sleep 0.35 && echo phase2-tail-survived"),
                    )]),
                )],
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        let detach_msg = slow_out
            .state
            .messages
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c-auto-detach"))
            .expect("auto-detach result");
        assert!(detach_msg.content.contains("\"managed\": true"));
        assert!(detach_msg.content.contains("\"autoDetached\": true"));
        assert!(detach_msg.content.contains("phase1-head"));
        assert_eq!(rt.list_managed_exec_jobs(Some(&tid)).len(), 1);

        let cur_snap = rt.get_task(&tid).unwrap().snapshot;
        let poll1 = rt
            .handle_kernel_tool(
                &tid,
                &cur_snap,
                &agent_key,
                &mk_call("p1", "exec.status", BTreeMap::new()),
                &[],
            )
            .await
            .unwrap();
        assert!(poll1.ok, "1st exec.status in turn must succeed: {}", poll1.output);
        let poll2 = rt
            .handle_kernel_tool(
                &tid,
                &cur_snap,
                &agent_key,
                &mk_call("p2", "exec.status", BTreeMap::new()),
                &[],
            )
            .await
            .unwrap();
        assert!(
            !poll2.ok && poll2.output.contains("禁止在同一轮重复调用 exec.status 空转轮询"),
            "2nd redundant exec.status in same turn while Running must be blocked: {}",
            poll2.output
        );

        let end_out = rt
            .execute_turn_tools(
                &tid,
                &cur_snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                vec![mk_call(
                    "c-sleep",
                    "turn.end",
                    BTreeMap::from([
                        ("outcome".into(), json!("succeeded")),
                        ("summary".into(), json!("休眠等待自动托管命令终结中断")),
                    ]),
                )],
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        assert!(end_out.turn_ended);

        let delivered = wait_until(|| {
            rt.store
                .replay(&rt.store.journal_path(&tid))
                .iter()
                .any(|e| {
                    e.kind == "task.input"
                        && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
                })
        })
        .await;
        assert!(
            delivered,
            "auto-detached child must survive turn.end and deliver interrupt wake"
        );
        let input_text = rt
            .store
            .replay(&rt.store.journal_path(&tid))
            .into_iter()
            .find(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .unwrap()
            .data["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            input_text.contains("phase1-head") && input_text.contains("phase2-tail-survived"),
            "both pre-detach and post-detach output must be preserved losslessly: {input_text}"
        );
    }

    #[tokio::test]
    async fn managed_exec_local_shell_sleeps_then_wakes_immediately_when_single_job_finishes() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("single", Some(SubagentRole::Worker));
        assert_eq!(
            rt.managed_exec_coalesce_window_ms(),
            DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS
        );
        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let calls = vec![
            mk_call(
                "c-exec-1",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 0.25 && echo managed-single-ok")),
                    ("managed".into(), json!(true)),
                    ("purpose".into(), json!("test single async shell")),
                ]),
            ),
            mk_call(
                "c-end-1",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("已托管执行，休眠等待结果投递")),
                ]),
            ),
        ];
        let out = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                calls,
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        assert!(out.turn_ended, "turn.end must close current turn into sleep");
        let exec_msg = out
            .state
            .messages
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c-exec-1"))
            .expect("exec tool result");
        assert!(exec_msg.content.contains("\"managed\": true"));
        assert!(exec_msg.content.contains("\"status\": \"running\""));
        let jobs = rt.list_managed_exec_jobs(Some(&tid));
        assert_eq!(jobs.len(), 1);
        let job_id = jobs[0].job_id.clone();

        let proj = rt.get_task(&tid).unwrap();
        assert_eq!(proj.snapshot.status, TaskStatus::Waiting);
        assert!(proj.waiting_on_managed_exec);
        assert_eq!(proj.running_managed_exec_count, 1);
        assert_eq!(proj.semantic_stage, "等待后台命令完成");
        assert!(!rt.is_agent_busy(&agent_key));
        let future_now = chrono::Utc::now() + chrono::Duration::seconds(900);
        assert!(!rt.detect_stalled_active_tasks_at(300, future_now).contains(&tid));

        let woke = wait_until(|| {
            rt.store
                .replay(&rt.store.journal_path(&tid))
                .iter()
                .any(|e| {
                    e.kind == "task.input"
                        && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
                })
        })
        .await;
        assert!(woke, "single managed job must deliver task.input immediately on completion");

        let events = rt.store.replay(&rt.store.journal_path(&tid));
        let input_ev = events
            .iter()
            .find(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .unwrap();
        assert_eq!(
            input_ev.data.get("deliveryEventId").and_then(Value::as_str),
            Some(format!("exec-batch:{job_id}").as_str())
        );
        assert!(input_ev.data["text"]
            .as_str()
            .unwrap()
            .contains("managed-single-ok"));
        assert!(
            events.iter().any(|e| e.kind == "task.queued"),
            "task must transition out of Waiting via task.queued"
        );
    }

    #[tokio::test]
    async fn managed_exec_30s_coalesce_batches_close_completions_and_flushes_on_window() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("batch", Some(SubagentRole::Worker));
        rt.restarting_freeze.store(true, Ordering::Relaxed);
        rt.managed_exec_coalesce_window_ms.store(350, Ordering::Relaxed);

        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let calls = vec![
            mk_call(
                "c-j1",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 0.08 && echo batch-item-1")),
                    ("managed".into(), json!(true)),
                ]),
            ),
            mk_call(
                "c-j2",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 0.16 && echo batch-item-2")),
                    ("managed".into(), json!(true)),
                ]),
            ),
            mk_call(
                "c-j3",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 0.70 && echo batch-item-late")),
                    ("managed".into(), json!(true)),
                ]),
            ),
            mk_call(
                "c-end",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("休眠等待 3 个托管命令")),
                ]),
            ),
        ];
        let out = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                calls,
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        assert!(out.turn_ended);
        let proj = rt.get_task(&tid).unwrap();
        assert_eq!(proj.running_managed_exec_count, 3);
        assert_eq!(proj.semantic_stage, "等待 3 个后台命令完成");

        let done = wait_until(|| {
            rt.list_managed_exec_jobs(Some(&tid))
                .into_iter()
                .filter(|j| j.delivered)
                .count()
                == 3
        })
        .await;
        assert!(done, "all 3 jobs must complete and be delivered");

        let inputs: Vec<_> = rt
            .store
            .replay(&rt.store.journal_path(&tid))
            .into_iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .collect();
        assert_eq!(
            inputs.len(),
            2,
            "j1+j2 should coalesce into 1 batch delivery, then j3 arrives as the 2nd; got: {inputs:?}"
        );
        let first_text = inputs[0].data["text"].as_str().unwrap();
        assert!(first_text.contains("共 2 项"));
        assert!(first_text.contains("batch-item-1"));
        assert!(first_text.contains("batch-item-2"));
        assert!(first_text.contains("仍有 1 个后台托管命令正在运行"));
        let second_text = inputs[1].data["text"].as_str().unwrap();
        assert!(second_text.contains("batch-item-late"));
        assert_eq!(rt.get_task(&tid).unwrap().snapshot.status, TaskStatus::Queued);
    }

    #[tokio::test]
    async fn managed_exec_wake_policy_all_waits_for_slow_sibling_past_coalesce_window() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("wait-all", Some(SubagentRole::Worker));
        rt.managed_exec_coalesce_window_ms.store(120, Ordering::Relaxed);

        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let calls = vec![
            mk_call(
                "c-a1",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 0.05 && echo all-fast")),
                    ("managed".into(), json!(true)),
                    ("wakePolicy".into(), json!("all")),
                ]),
            ),
            mk_call(
                "c-a2",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 0.45 && echo all-slow")),
                    ("managed".into(), json!(true)),
                    ("wakePolicy".into(), json!("all")),
                ]),
            ),
            mk_call(
                "c-end",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("wait all")),
                ]),
            ),
        ];
        drop(
            rt.execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                calls,
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await,
        );

        tokio::time::sleep(Duration::from_millis(250)).await;
        let early_inputs = rt
            .store
            .replay(&rt.store.journal_path(&tid))
            .into_iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .count();
        assert_eq!(early_inputs, 0, "wakePolicy=all must buffer even past coalesce window");

        let done = wait_until(|| {
            rt.list_managed_exec_jobs(Some(&tid))
                .into_iter()
                .filter(|j| j.delivered)
                .count()
                == 2
        })
        .await;
        assert!(done);
        let inputs: Vec<_> = rt
            .store
            .replay(&rt.store.journal_path(&tid))
            .into_iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .collect();
        assert_eq!(inputs.len(), 1, "both jobs delivered in a single batch");
        let body = inputs[0].data["text"].as_str().unwrap();
        assert!(body.contains("all-fast") && body.contains("all-slow"));
    }

    #[tokio::test]
    async fn managed_exec_stop_and_cancel_kill_process_group_without_waking() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("cancel-stop", Some(SubagentRole::Worker));
        let marker = ws_tmp.path.join("should-not-exist.txt");
        let marker_str = marker.display().to_string();

        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let calls = vec![
            mk_call(
                "c-kill",
                "exec_command",
                BTreeMap::from([
                    (
                        "command".into(),
                        json!(format!("sleep 30 && touch '{marker_str}'")),
                    ),
                    ("managed".into(), json!(true)),
                ]),
            ),
            mk_call(
                "c-end",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("sleep on long cmd")),
                ]),
            ),
        ];
        drop(
            rt.execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                calls,
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await,
        );

        assert!(rt.has_pending_managed_exec(&tid));
        let status_res = rt
            .handle_kernel_tool(
                &tid,
                &rt.get_task(&tid).unwrap().snapshot,
                &agent_key,
                &mk_call("st-1", "exec.status", BTreeMap::new()),
                &[],
            )
            .await
            .unwrap();
        assert!(status_res.ok);
        let st_json: Value = serde_json::from_str(&status_res.output).unwrap();
        assert_eq!(st_json["jobs"].as_array().unwrap().len(), 1);
        let job_id = st_json["jobs"][0]["jobId"].as_str().unwrap().to_string();

        rt.stop_task(&tid, "user stopped").await.expect("stop_task");
        tokio::time::sleep(Duration::from_millis(120)).await;

        assert!(!rt.has_pending_managed_exec(&tid));
        let job = rt
            .list_managed_exec_jobs(Some(&tid))
            .into_iter()
            .find(|j| j.job_id == job_id)
            .unwrap();
        assert_eq!(job.status, ManagedExecStatus::Cancelled);
        assert!(job.delivered);
        assert!(
            !marker.exists(),
            "process group must be terminated before timer expires"
        );
        let managed_inputs = rt
            .store
            .replay(&rt.store.journal_path(&tid))
            .into_iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .count();
        assert_eq!(
            managed_inputs, 0,
            "stopped task must not receive managed_exec wakeup"
        );
    }

    #[tokio::test]
    async fn managed_exec_boot_recovery_marks_running_interrupted_and_wakes_task() {
        let (data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("boot", Some(SubagentRole::Worker));
        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let calls = vec![
            mk_call(
                "c-b1",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 30")),
                    ("managed".into(), json!(true)),
                ]),
            ),
            mk_call(
                "c-end",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("sleep before crash")),
                ]),
            ),
        ];
        drop(
            rt.execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                calls,
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await,
        );
        assert!(data_tmp.path.join("managed-exec-jobs.json").exists());
        let job_id = rt.list_managed_exec_jobs(Some(&tid))[0].job_id.clone();
        drop(rt);

        let cfg2 = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(data_tmp.path.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt2 = KernelRuntime::new(cfg2, false);

        let recovered_job = rt2
            .list_managed_exec_jobs(Some(&tid))
            .into_iter()
            .find(|j| j.job_id == job_id)
            .expect("job loaded on boot");
        assert_eq!(recovered_job.status, ManagedExecStatus::InterruptedByRestart);
        assert!(recovered_job.delivered);

        let evs = rt2.store.replay(&rt2.store.journal_path(&tid));
        let interruption_input = evs
            .iter()
            .find(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .expect("interrupted job must deliver task.input on boot");
        assert!(interruption_input.data["text"]
            .as_str()
            .unwrap()
            .contains("因服务重启中断"));
    }

    #[tokio::test]
    async fn managed_remote_exec_validates_synchronously_and_redacts_secrets() {
        let (_data_tmp, _ws_tmp, rt, tid, explicit_key, _) = setup_runtime_and_task("remote", None);
        let snap = rt.get_task(&tid).unwrap().snapshot;

        let danger = rt
            .handle_kernel_tool(
                &tid,
                &snap,
                &explicit_key,
                &mk_call(
                    "r-danger",
                    "remote.exec",
                    BTreeMap::from([
                        ("device".into(), json!("node-1")),
                        ("command".into(), json!("rm -rf /")),
                        ("managed".into(), json!(true)),
                    ]),
                ),
                &[],
            )
            .await
            .unwrap();
        assert!(!danger.ok);
        assert!(rt.list_managed_exec_jobs(Some(&tid)).is_empty());

        let no_vault = rt
            .handle_kernel_tool(
                &tid,
                &snap,
                &explicit_key,
                &mk_call(
                    "r-vault",
                    "remote.exec",
                    BTreeMap::from([
                        ("device".into(), json!("node-1")),
                        ("command".into(), json!("whoami")),
                        ("useSudo".into(), json!(true)),
                        ("managed".into(), json!(true)),
                    ]),
                ),
                &[],
            )
            .await
            .unwrap();
        assert!(!no_vault.ok);
        assert!(no_vault.output.contains("no sudo password found"));
        assert!(rt.list_managed_exec_jobs(Some(&tid)).is_empty());

        let secret = "SUpErSeCrEtVault99";
        let ack_str = rt
            .execute_remote_exec_unified(
                &tid,
                &explicit_key,
                &mk_call(
                    "r-secret",
                    "remote.exec",
                    BTreeMap::from([
                        ("device".into(), json!("missing-zterm-device")),
                        ("command".into(), json!("echo ok")),
                        ("managed".into(), json!(true)),
                    ]),
                ),
                "missing-zterm-device",
                "echo ok",
                format!("printf '%s\\n' '{secret}' | sudo -S echo ok"),
                vec![secret.to_string()],
                true,
                true,
                ManagedExecWakePolicy::Each,
                Some(60),
                crate::managed_exec::remote_exec::RemoteExecZTermOpts::default(),
            )
            .await
            .expect("spawn remote ack");
        let ack: Value = serde_json::from_str(&ack_str).unwrap();
        let job_id = ack["jobId"].as_str().unwrap().to_string();
        let log_path = ack["logPath"].as_str().unwrap().to_string();

        let settled = wait_until(|| {
            rt.list_managed_exec_jobs(Some(&tid))
                .into_iter()
                .any(|j| j.job_id == job_id && j.status.is_terminal())
        })
        .await;
        assert!(settled);

        let jobs_json = std::fs::read_to_string(rt.managed_exec_jobs_path()).unwrap();
        assert!(
            !jobs_json.contains(secret),
            "managed-exec-jobs.json must never contain secret"
        );
        if let Ok(log_txt) = std::fs::read_to_string(&log_path) {
            assert!(!log_txt.contains(secret), "log file must redact secret");
        }
    }

    #[tokio::test]
    async fn drain_pipe_pump_aborts_stuck_background_descendant_pipe() {
        let mut cmd = Command::new("/bin/bash");
        cmd.arg("-c")
            .arg("sleep 30 & echo ready")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id();
        let sink = LiveOutputCapture::new_in_memory(Vec::new());
        let mut out_pump = tokio::spawn(pump_pipe_to_capture(
            child.stdout.take(),
            Arc::clone(&sink),
            false,
        ));
        let mut err_pump = tokio::spawn(pump_pipe_to_capture(
            child.stderr.take(),
            Arc::clone(&sink),
            true,
        ));
        let _ignored = child.wait().await.unwrap();
        let t0 = std::time::Instant::now();
        drain_pipe_pump(&mut out_pump, 200).await;
        drain_pipe_pump(&mut err_pump, 200).await;
        let elapsed = t0.elapsed();
        if let Err(err) = stop_process_group(&mut child, pid).await {
            eprintln!("[ha-runtime][managed_exec] test cleanup stop_process_group failed: {err}");
        }
        assert!(
            elapsed < Duration::from_secs(1),
            "drain_pipe_pump hung for {elapsed:?} on descendant keeping stdout pipe open"
        );
        let (stdout, _) = sink.take_sync_streams().await;
        assert!(stdout.contains("ready"), "stdout should capture output before abort: {stdout:?}");
    }

    #[test]
    fn split_submodules_exist() {
        let sink = crate::managed_exec::capture::LiveOutputCapture::new_in_memory(Vec::new());
        let _ = sink;
        let _ = crate::managed_exec::ops::op_exec_status;
        let _ = std::any::type_name::<crate::managed_exec::exec_types::ManagedJobSeed<'_>>();
    }

    #[tokio::test]
    async fn managed_exec_timeout_ms_does_not_truncate_timeout_secs_and_surfaces_timeout_metadata() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("timeout-precedence", None);
        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);

        let out = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                vec![mk_call(
                    "c-timeout-prec",
                    "exec_command",
                    BTreeMap::from([
                        ("command".into(), json!("sleep 1.4 && echo survived")),
                        ("managed".into(), json!(true)),
                        ("timeoutMs".into(), json!(1000)),
                        ("timeoutSecs".into(), json!(30)),
                    ]),
                )],
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        let msg = out
            .state
            .messages
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c-timeout-prec"))
            .expect("detach result");
        let json_body = msg
            .content
            .find('{')
            .map(|idx| &msg.content[idx..])
            .unwrap_or(&msg.content);
        let parsed: Value = serde_json::from_str(json_body)
            .unwrap_or_else(|e| panic!("detach payload not json ({e}): {}", msg.content));
        assert_eq!(parsed["timeoutSecs"], json!(30));
        assert_eq!(parsed["defaultTimeoutSecs"], json!(600));
        assert_eq!(parsed["maxTimeoutSecs"], json!(3600));
        assert_eq!(parsed["canModifyTimeout"], json!(true));
        let job_id = parsed["jobId"].as_str().unwrap().to_string();

        let finished = wait_until(|| {
            rt.list_managed_exec_jobs(Some(&tid))
                .into_iter()
                .any(|j| j.job_id == job_id && j.status.is_terminal())
        })
        .await;
        assert!(finished, "managed job should finish");
        let done = rt
            .list_managed_exec_jobs(Some(&tid))
            .into_iter()
            .find(|j| j.job_id == job_id)
            .expect("job exists");
        assert_eq!(
            done.status,
            ManagedExecStatus::Succeeded,
            "timeoutMs=1000 must not kill timeoutSecs=30 job: {done:?}"
        );
    }

    #[tokio::test]
    async fn managed_exec_set_timeout_updates_running_job_live() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("set-timeout-live", None);
        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);

        let out = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                vec![mk_call(
                    "c-start-long",
                    "exec_command",
                    BTreeMap::from([
                        ("command".into(), json!("sleep 20")),
                        ("managed".into(), json!(true)),
                        ("timeoutSecs".into(), json!(60)),
                    ]),
                )],
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        let msg = out
            .state
            .messages
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c-start-long"))
            .expect("detach result");
        let json_body = msg
            .content
            .find('{')
            .map(|idx| &msg.content[idx..])
            .unwrap_or(&msg.content);
        let parsed: Value = serde_json::from_str(json_body)
            .unwrap_or_else(|e| panic!("detach payload not json ({e}): {}", msg.content));
        let job_id = parsed["jobId"].as_str().unwrap().to_string();

        let cur_snap = rt.get_task(&tid).unwrap().snapshot;
        let upd = rt
            .handle_kernel_tool(
                &tid,
                &cur_snap,
                &agent_key,
                &mk_call(
                    "c-set-timeout",
                    "exec.set_timeout",
                    BTreeMap::from([
                        ("jobId".into(), json!(job_id)),
                        ("timeoutSecs".into(), json!(120)),
                    ]),
                ),
                &[],
            )
            .await
            .expect("dispatch exec.set_timeout");
        assert!(upd.ok, "exec.set_timeout failed: {}", upd.output);
        let upd_json: Value = serde_json::from_str(&upd.output).expect("set_timeout json");
        assert_eq!(upd_json["previousTimeoutSecs"], json!(60));
        assert_eq!(upd_json["timeoutSecs"], json!(120));

        let cancel_res = rt
            .handle_kernel_tool(
                &tid,
                &cur_snap,
                &agent_key,
                &mk_call(
                    "c-cancel",
                    "exec.cancel",
                    BTreeMap::from([("jobId".into(), json!(job_id))]),
                ),
                &[],
            )
            .await
            .expect("cancel job");
        assert!(cancel_res.ok, "cancel failed: {}", cancel_res.output);
        let _ = wait_until(|| {
            rt.list_managed_exec_jobs(Some(&tid))
                .into_iter()
                .any(|j| j.job_id == job_id && j.status.is_terminal())
        })
        .await;
    }

    #[tokio::test]
    async fn dead_leader_finalize_turn_cascade_stops_live_child_worker() {
        let (_data_tmp, ws_tmp, rt, lead_id, explicit_key, agent_key) =
            setup_runtime_and_task("leader-cascade", None);
        let lead_proj = rt.get_task(&lead_id).unwrap().snapshot.project_id.clone();
        let child_id = rt
            .create_task(
                TaskCreateInput {
                    title: "Child worker".into(),
                    directive: "work".into(),
                    project_id: lead_proj,
                    creator_id: Some(explicit_key),
                    initial_owner: Some(agent_key.clone()),
                    agent_key: Some(agent_key),
                    workspace_cwd: Some(ws_tmp.path.display().to_string()),
                    parent_task_id: Some(lead_id.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create child")
            .snapshot
            .task_id;
        assert!(!rt.live_child_ids(&lead_id).is_empty());

        let jpath = rt.store.journal_path(&lead_id);
        rt.store
            .append(
                &jpath,
                "task.failed",
                BTreeMap::from([
                    ("code".into(), json!("fatal_test")),
                    ("message".into(), json!("leader crashed")),
                ]),
            )
            .expect("append leader failure");
        rt.finalize_turn(&lead_id, None);

        let closed_ok = wait_until(|| {
            rt.get_task(&child_id)
                .map(|t| t.snapshot)
                .is_some_and(|s| s.stage == Some(TaskStage::Closed) || s.status.is_terminal())
        })
        .await;
        assert!(
            closed_ok,
            "child worker must be cascade-stopped after dead leader finalize_turn"
        );
        let child_closed = rt.get_task(&child_id).expect("child exists").snapshot;
        assert_eq!(child_closed.status, TaskStatus::Stopped);
        assert!(rt.live_child_ids(&lead_id).is_empty());
    }
