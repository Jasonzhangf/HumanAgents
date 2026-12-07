use super::*;

impl KernelRuntime {
    pub(super) async fn handle_task_mutate_tool(
        self: &Arc<Self>,
        task_id: &str,
        _snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
        _turn_file_changes: &[FileChangeRecord],
    ) -> Option<ha_types::ToolResult> {
        let ok = |out: String| ha_types::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: true,
            output: out,
            semantic: None,
        };
        let err = |msg: String| ha_types::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: false,
            output: msg,
            semantic: None,
        };
        match call.name.as_str() {
            "task.inspect" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                match self.get_task(tid) {
                    Some(t) => {
                        let now = chrono::Utc::now();
                        let calc_idle_secs = |ts_str: &str| -> i64 {
                            chrono::DateTime::parse_from_rfc3339(ts_str)
                                .map(|dt| now.signed_duration_since(dt.with_timezone(&chrono::Utc)).num_seconds().max(0))
                                .unwrap_or(0)
                        };
                        let (is_active, is_queued, children_obs) = {
                            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                            let active = st.active.contains(tid);
                            let queued = st.queue.iter().any(|q| q == tid);
                            let kids: Vec<serde_json::Value> = st
                                .tasks
                                .values()
                                .filter(|c| !c.archived && c.parent_task_id.as_deref() == Some(tid))
                                .map(|c| {
                                    let c_blocked_reason = c
                                        .pending_approval
                                        .as_ref()
                                        .map(|p| p.reason.as_str())
                                        .or_else(|| c.error.as_ref().map(|e| e.message.as_str()))
                                        .or(c.waiting_question.as_deref());
                                    json!({
                                        "taskId": c.task_id,
                                        "title": c.title,
                                        "subagentRole": c.subagent_role,
                                        "agentKey": c.agent_key,
                                        "status": c.status,
                                        "stage": c.stage,
                                        "isActivelyRunning": st.active.contains(&c.task_id),
                                        "isQueued": st.queue.iter().any(|q| q == &c.task_id),
                                        "idleSeconds": calc_idle_secs(&c.updated_at),
                                        "blockedReason": c_blocked_reason,
                                    })
                                })
                                .collect();
                            (active, queued, kids)
                        };
                        let journal_tail = self.read_task_journal_tail(tid, 40);
                        let recent_steps: Vec<serde_json::Value> = journal_tail
                            .iter()
                            .filter(|e| {
                                matches!(
                                    e.kind.as_str(),
                                    "tool.call"
                                        | "tool.result"
                                        | "model.text"
                                        | "task.error"
                                        | "task.blocked"
                                        | "approval.requested"
                                        | "checkpoint.saved"
                                )
                            })
                            .rev()
                            .take(8)
                            .cloned()
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .map(|e| {
                                json!({
                                    "seq": e.seq,
                                    "ts": e.ts,
                                    "kind": e.kind,
                                    "name": e.data.get("name"),
                                    "ok": e.data.get("ok"),
                                    "summary": e.data.get("output")
                                        .or_else(|| e.data.get("text"))
                                        .or_else(|| e.data.get("reason"))
                                        .or_else(|| e.data.get("message"))
                                        .and_then(|v| v.as_str())
                                        .map(|s| s.chars().take(180).collect::<String>()),
                                })
                            })
                            .collect();
                        let blocked_reason = t
                            .snapshot
                            .pending_approval
                            .as_ref()
                            .map(|p| p.reason.as_str())
                            .or_else(|| t.snapshot.error.as_ref().map(|e| e.message.as_str()))
                            .or(t.snapshot.waiting_question.as_deref());
                        let mut out = json!(t);
                        if let Some(obj) = out.as_object_mut() {
                            obj.insert(
                                "liveObservation".into(),
                                json!({
                                    "isActivelyRunning": is_active,
                                    "isQueued": is_queued,
                                    "isBlocked": matches!(t.snapshot.status, ha_types::TaskStatus::Blocked | ha_types::TaskStatus::Waiting),
                                    "idleSeconds": calc_idle_secs(&t.snapshot.updated_at),
                                    "blockedReason": blocked_reason,
                                    "recentSteps": recent_steps,
                                    "children": children_obs,
                                    "availableActions": [
                                        "approval.approve",
                                        "approval.reject",
                                        "task.steer",
                                        "task.resume",
                                        "task.stop",
                                        "task.close"
                                    ],
                                }),
                            );
                        }
                        Some(ok(out.to_string()))
                    }
                    None => Some(err(format!("unknown task: {tid}"))),
                }
            }
            "task.handoff" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let to = call
                    .arguments
                    .get("toOwner")
                    .and_then(|v| v.as_str())
                    .unwrap_or(DEFAULT_CEO_AGENT_KEY);
                let stage: TaskStage = call
                    .arguments
                    .get("stage")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or(TaskStage::ReadyForReview);
                let reason = call.arguments.get("reason").and_then(|v| v.as_str());
                let manager_advisory = self.detect_unproductive_handoff_advisory(tid, holder, to);
                let epoch = self
                    .get_task(tid)
                    .map(|t| t.snapshot.owner_epoch)
                    .unwrap_or(1);
                match task_handoff_op(&self.store, tid, holder, to, epoch, stage, reason, None) {
                    Ok(s) => {
                        self.cache_task_snapshot(tid, s.clone());
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": tid, "handedTo": to, "stage": stage }),
                        );
                        if let Some(ref adv) = manager_advisory {
                            let mgr = self.resolve_origin_initiator(&s);
                            let _ = self.send_agent_comm(
                                "framework-manager-advisory",
                                &mgr,
                                &format!("无进展往返提醒（{}）", s.title),
                                adv,
                            );
                        }
                        if matches!(stage, TaskStage::Executing | TaskStage::Dispatching) {
                            let is_currently_active = self.defer_requeue_if_active(tid);
                            if !is_currently_active {
                                let _ = self.enqueue(tid);
                            }
                        } else if stage == TaskStage::ReadyForReview {
                            let _ = self.inspect_task_anomalies();
                        }
                        if let Some(adv) = manager_advisory {
                            Some(ok(json!({ "task": s, "managerAdvisory": adv }).to_string()))
                        } else {
                            Some(ok(json!(s).to_string()))
                        }
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "task.resume" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let new_dir = call
                    .arguments
                    .get("directive")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(existing) = self.get_task(tid) else {
                    return Some(err(format!("unknown task: {tid}")));
                };
                let previous_status = existing.snapshot.status;
                // `BUG-0025` second bypass closure: the tool path must go through the single
                // guarded resume transition — never `enqueue` directly. `resume_task_by_actor`
                // validates archived / terminal / `TaskStage::Closed` **before** any side effect
                // (`task.resumed` append, snapshot commit, queue push), so a rejected resume
                // leaves the Journal and scheduler state untouched.
                // `holder` is the acting owner's agent key resolved by the turn loop
                // (`current_owner` / `agent_key` / CEO fallback), i.e. the true resume actor.
                let actor = holder;
                if let Err(e) = self.resume_task_by_actor(tid, actor) {
                    return Some(err(e.to_string()));
                }
                // Directive write runs **after** the state gate passed: a rejected resume can no
                // longer pollute the Journal with a directive / stage change.
                if let Some(d) = new_dir {
                    let mut upd = std::collections::BTreeMap::new();
                    upd.insert("directive".into(), serde_json::Value::String(d.to_string()));
                    upd.insert(
                        "stage".into(),
                        serde_json::Value::String("executing".into()),
                    );
                    if let Err(e) = self.persist_task_update(tid, upd) {
                        return Some(err(format!("task.resume 更新指令失败：{e}")));
                    }
                }
                Some(ok(json!({ "resumed": true, "taskId": tid, "previousStatus": previous_status }).to_string()))
            }
            "task.update" => {
                // An update always names its target. A missing or non-string taskId must not be
                // silently rewritten to the task that issued the tool call (`BUG-0040`).
                let Some(tid) = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .filter(|v| !v.trim().is_empty())
                else {
                    return Some(err(
                        "task.update: taskId must be a non-empty string naming the task to update".to_string()
                    ));
                };
                let Some(existing_task) = self.get_task(tid) else {
                    return Some(err(format!("unknown task: {tid}")));
                };
                let update_mode = call
                    .arguments
                    .get("deliveryMode")
                    .or_else(|| call.arguments.get("delivery_mode"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase());
                let live_target = matches!(
                    existing_task.snapshot.status,
                    ha_types::TaskStatus::Running | ha_types::TaskStatus::Waiting
                );
                if live_target && update_mode.as_deref() == Some("queue") {
                    return Some(err(format!(
                        "task.update({tid}): deliveryMode=queue is unsupported for {:?}; \
                         use deliveryMode=steer or update the task when Created/Queued",
                        existing_task.snapshot.status
                    )));
                }
                let new_directive_raw = call
                    .arguments
                    .get("directive")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let aligned_directive_owned = new_directive_raw.map(|d| {
                    if d.contains("[原始需求锚点 · Origin Anchor") {
                        d.to_string()
                    } else if let Some(anchor) = self.resolve_origin_anchor_for_task(tid) {
                        format!(
                            "{anchor}\n【目标更新对齐校验】本次目标更新必须严格对齐上方「原始需求锚点」，不得偏离或擅自膨胀原始用户需求/Ticket 边界。\n\n---\n{d}"
                        )
                    } else {
                        d.to_string()
                    }
                });
                let new_directive = aligned_directive_owned.as_deref();
                let edited_in_queue = matches!(
                    existing_task.snapshot.status,
                    ha_types::TaskStatus::Queued | ha_types::TaskStatus::Created
                );
                if let Some(dir_text) = new_directive {
                    let mode = update_mode.as_deref().unwrap_or("steer");
                    if !matches!(mode, "queue" | "steer") {
                        return Some(err(format!(
                            "task.update({tid}): unsupported deliveryMode={mode}; use queue or steer"
                        )));
                    }
                    if existing_task.snapshot.archived
                        || existing_task.snapshot.stage == Some(TaskStage::Closed)
                        || (!edited_in_queue
                            && !matches!(
                                existing_task.snapshot.status,
                                ha_types::TaskStatus::Running | ha_types::TaskStatus::Waiting
                            ))
                    {
                        return Some(err(format!(
                            "task.update({tid}): directive delivery is unsupported in state \
                             {:?} (stage={:?}, archived={})",
                            existing_task.snapshot.status,
                            existing_task.snapshot.stage,
                            existing_task.snapshot.archived
                        )));
                    }
                    if !edited_in_queue {
                        // An update always addresses `tid`. Dependency edges do not identify an
                        // instruction queue: never edit or create another task as a follow-up.
                        if tid == task_id {
                            return Some(err(format!(
                                "task.update({tid}): cannot steer the task executing this tool; \
                                 ask its issuer to steer it"
                            )));
                        }
                        return match self.steer_task(tid, dir_text, Vec::new()).await {
                            Ok(steered) => Some(ok(json!({
                                "updated": true,
                                "steered": true,
                                "deliveryMode": "steer",
                                "taskId": tid,
                                "task": steered,
                            })
                            .to_string())),
                            Err(e) => Some(err(e.to_string())),
                        };
                    }
                }
                let mut upd = std::collections::BTreeMap::new();
                if let Some(t) = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    upd.insert("title".into(), serde_json::Value::String(t.to_string()));
                }
                if let Some(n) = call.arguments.get("progressNote").and_then(|v| v.as_str()) {
                    upd.insert(
                        "progressNote".into(),
                        serde_json::Value::String(n.to_string()),
                    );
                }
                if let Some(d) = new_directive {
                    upd.insert("directive".into(), serde_json::Value::String(d.to_string()));
                }
                if let Some(s) = call.arguments.get("stage").and_then(|v| v.as_str()) {
                    // Terminal state gate (`BUG-0025`): `task.update` must not be a second way to
                    // revive a closed/terminal task. The judge is the one owned by
                    // `task_lifecycle::transitions::resume_task_by_actor`
                    // (`crates/ha-runtime/src/task_lifecycle/transitions.rs:515`) — same
                    // expression, same ordering (decide before any journal append); it is not a
                    // third rule. Keep the two literal expressions identical and update both
                    // together.
                    let revives = matches!(s, "executing" | "dispatching");
                    if revives
                        && (existing_task.snapshot.stage == Some(TaskStage::Closed)
                            || existing_task.snapshot.status.is_terminal())
                    {
                        return Some(err(format!(
                            "任务 {tid} 已关闭（stage={:?}, status={:?}），已关闭任务不可再置为 stage={s}，\
                             请使用 task.resume 的 re-open 入口",
                            existing_task.snapshot.stage, existing_task.snapshot.status
                        )));
                    }
                    if s != "closed" {
                        upd.insert("stage".into(), serde_json::Value::String(s.to_string()));
                    }
                }
                if let Err(e) = self.persist_task_update(tid, upd) {
                    return Some(err(e.to_string()));
                }

                // The update is already committed and broadcast through the single
                // `task.updated` fact above. A retained live turn resumes its own message
                // prefix and consumes this event through the sole context consumption owner
                // (`turn_loop::context::assemble_turn_context`), so re-appending a coalesced
                // `task.input` here would only replay the directive as a user decision AND
                // clear approval/waiting state (`BUG-0040`).

                self.broadcast_update("task.updated", json!({ "taskId": tid }));
                Some(ok(json!({
                    "updated": true,
                    "editedInQueue": edited_in_queue,
                    "taskId": tid
                })
                .to_string()))
            }
            "plan.update" => {
                let target_tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let steps_val = call
                    .arguments
                    .get("steps")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let parsed: Vec<ha_types::PlanStep> = steps_val
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .enumerate()
                            .filter_map(|(i, item)| {
                                let title = item.get("title")?.as_str()?.to_string();
                                let id = item
                                    .get("id")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| format!("step-{}", i + 1));
                                let status = item
                                    .get("status")
                                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                                    .unwrap_or(ha_types::PlanStepStatus::Pending);
                                Some(ha_types::PlanStep {
                                    id,
                                    title,
                                    status,
                                    previous_title: None,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                match self.update_task_plan_steps(target_tid, parsed) {
                    Ok(t) => Some(ok(
                        json!({ "ok": true, "planSteps": t.snapshot.plan_steps }).to_string(),
                    )),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_types::{TaskSnapshot, TaskStatus};
    use std::collections::BTreeMap;

    /// Isolated runtime rooted in a fresh temp dir (fake provider = no live model calls).
    fn isolated_runtime() -> (Arc<KernelRuntime>, std::path::PathBuf) {
        let dir = std::env::temp_dir()
            .join(format!("ha-resume-tool-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create temp data root");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (KernelRuntime::new(cfg, false), dir)
    }

    /// Install a task with an explicit status/stage so the tool path is exercised against real
    /// `RuntimeState` / Journal truth rather than a mocked return value.
    fn install_task(
        rt: &Arc<KernelRuntime>,
        task_id: &str,
        status: TaskStatus,
        stage: Option<TaskStage>,
    ) -> TaskSnapshot {
        let mut cm = BTreeMap::new();
        cm.insert("title".into(), json!(format!("Title {task_id}")));
        cm.insert("directive".into(), json!("original directive"));
        cm.insert("projectId".into(), json!("p-resume-tool"));
        let _ = rt
            .store
            .append(&rt.store.journal_path(task_id), "task.created", cm);
        let mut snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": task_id,
            "title": format!("Title {task_id}"),
            "directive": "original directive",
            "projectId": "p-resume-tool",
            "status": status,
            "ownerEpoch": 0,
            "createdAt": chrono::Utc::now().to_rfc3339(),
            "updatedAt": chrono::Utc::now().to_rfc3339(),
        }))
        .expect("deserialize base task snapshot");
        snap.status = status;
        snap.stage = stage;
        rt.write_state().tasks.insert(task_id.to_string(), snap.clone());
        snap
    }

    /// Real Journal truth: how many `task.resumed` entries exist on disk for this task.
    fn journal_kind_count(rt: &Arc<KernelRuntime>, task_id: &str, kind: &str) -> usize {
        rt.read_task_journal_tail(task_id, 500)
            .iter()
            .filter(|e| e.kind == kind)
            .count()
    }

    /// Real scheduler truth: is the task in `state.active` or `state.queue`?
    fn queued_or_active(rt: &Arc<KernelRuntime>, task_id: &str) -> bool {
        let st = rt.read_state();
        st.active.contains(task_id) || st.queue.iter().any(|q| q == task_id)
    }

    /// Invoke the real tool path (`task.resume`) exactly as the turn loop does.
    async fn call_task_resume(
        rt: &Arc<KernelRuntime>,
        task_id: &str,
        directive: Option<&str>,
    ) -> ha_types::ToolResult {
        let snap = install_snapshot_for_call(rt, task_id);
        let mut arguments: BTreeMap<String, serde_json::Value> = BTreeMap::new();
        arguments.insert("taskId".into(), json!(task_id));
        if let Some(d) = directive {
            arguments.insert("directive".into(), json!(d));
        }
        let call = ha_types::ToolCall {
            call_id: "c-resume".into(),
            name: "task.resume".into(),
            arguments,
        };
        rt.handle_task_mutate_tool(task_id, &snap, "p-resume-tool:implicit", &call, &[])
            .await
            .expect("task.resume must be handled by the mutate tool path")
    }

    fn install_snapshot_for_call(rt: &Arc<KernelRuntime>, task_id: &str) -> TaskSnapshot {
        rt.get_task(task_id)
            .map(|t| t.snapshot)
            .unwrap_or_else(|| panic!("task {task_id} must exist"))
    }

    /// `BUG-0025` second bypass: stage `Closed` must be rejected at the **tool** entry, with zero
    /// Journal `task.resumed` and no scheduler membership.
    #[tokio::test]
    async fn task_resume_tool_rejects_closed_stage_without_side_effects() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "tool-closed-stage",
            TaskStatus::Running,
            Some(TaskStage::Closed),
        );

        let res = call_task_resume(&rt, "tool-closed-stage", Some("new directive")).await;

        assert!(!res.ok, "closed-stage resume must fail: {}", res.output);
        assert!(
            res.output.contains("已关闭任务不可 resume"),
            "tool must surface the guarded transition error verbatim: {}",
            res.output
        );
        assert_eq!(
            journal_kind_count(&rt, "tool-closed-stage", "task.resumed"),
            0,
            "rejected resume must not append task.resumed to the Journal"
        );
        assert_eq!(
            journal_kind_count(&rt, "tool-closed-stage", "task.updated"),
            0,
            "directive must not be written when the state gate rejects the resume"
        );
        assert!(
            !queued_or_active(&rt, "tool-closed-stage"),
            "rejected resume must not enter state.queue / state.active"
        );
        let snap = rt.get_task("tool-closed-stage").expect("task cached").snapshot;
        assert_eq!(
            snap.directive, "original directive",
            "rejected resume must not overwrite the directive"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `BUG-0025` second bypass (`task.update`): a closed/terminal task must not be revived by
    /// `task.update(stage=executing)`. The judge is the one owned by
    /// `transitions::resume_task_by_actor`; this test anchors the *absence* of the
    /// `task.updated` journal entry, not just the returned error.
    #[tokio::test]
    async fn task_update_tool_rejects_reviving_closed_task_without_journal_write() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "update-closed-stage",
            TaskStatus::Running,
            Some(TaskStage::Closed),
        );

        let res = call_task_update_stage(&rt, "update-closed-stage", "executing").await;

        assert!(
            !res.ok,
            "task.update(stage=executing) on a closed task must fail: {}",
            res.output
        );
        assert_eq!(
            journal_kind_count(&rt, "update-closed-stage", "task.updated"),
            0,
            "rejected update must not append task.updated to the Journal"
        );
        let snap = rt
            .get_task("update-closed-stage")
            .expect("task cached")
            .snapshot;
        assert_eq!(
            snap.stage,
            Some(TaskStage::Closed),
            "rejected update must leave the stage untouched"
        );
        assert!(
            !queued_or_active(&rt, "update-closed-stage"),
            "rejected update must not enter state.queue / state.active"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Terminal status without `Closed` stage is equally non-revivable through `task.update`.
    #[tokio::test]
    async fn task_update_tool_rejects_reviving_terminal_status() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "update-succeeded",
            TaskStatus::Succeeded,
            Some(TaskStage::Executing),
        );

        let res = call_task_update_stage(&rt, "update-succeeded", "dispatching").await;

        assert!(
            !res.ok,
            "task.update(stage=dispatching) on a terminal task must fail: {}",
            res.output
        );
        assert_eq!(
            journal_kind_count(&rt, "update-succeeded", "task.updated"),
            0,
            "rejected update must append zero task.updated entries"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Positive control: a live task still accepts `task.update(stage=executing)` and the change
    /// reaches the Journal — proving the gate is a guard, not a blanket ban.
    #[tokio::test]
    async fn task_update_tool_allows_stage_change_on_live_task() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "update-live",
            TaskStatus::Queued,
            Some(TaskStage::Dispatching),
        );

        let res = call_task_update_stage(&rt, "update-live", "executing").await;

        assert!(
            res.ok,
            "live task must accept task.update(stage=executing): {}",
            res.output
        );
        assert_eq!(
            journal_kind_count(&rt, "update-live", "task.updated"),
            1,
            "accepted update must append exactly one task.updated entry"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn call_task_update_stage(
        rt: &Arc<KernelRuntime>,
        task_id: &str,
        stage: &str,
    ) -> ha_types::ToolResult {
        let snap = install_snapshot_for_call(rt, task_id);
        let mut arguments: BTreeMap<String, serde_json::Value> = BTreeMap::new();
        arguments.insert("taskId".into(), json!(task_id));
        arguments.insert("stage".into(), json!(stage));
        let call = ha_types::ToolCall {
            call_id: "c-update-stage".into(),
            name: "task.update".into(),
            arguments,
        };
        rt.handle_task_mutate_tool(task_id, &snap, "p-resume-tool:implicit", &call, &[])
            .await
            .expect("task.update must be handled by the mutate tool path")
    }


    #[tokio::test]
    async fn task_resume_tool_rejects_terminal_status_without_side_effects() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "tool-succeeded",
            TaskStatus::Succeeded,
            Some(TaskStage::Executing),
        );

        let res = call_task_resume(&rt, "tool-succeeded", None).await;

        assert!(!res.ok, "terminal-status resume must fail: {}", res.output);
        assert!(
            res.output.contains("已关闭任务不可 resume"),
            "terminal status must reuse the same guarded rejection: {}",
            res.output
        );
        assert_eq!(
            journal_kind_count(&rt, "tool-succeeded", "task.resumed"),
            0,
            "rejected resume must append zero task.resumed entries"
        );
        assert!(
            !queued_or_active(&rt, "tool-succeeded"),
            "rejected resume must not be enqueued"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression guard: a legal live state still resumes through the tool path and records
    /// exactly one `task.resumed` — proving the bypass closure did not delete the legal path.
    #[tokio::test]
    async fn task_resume_tool_allows_live_state_and_records_task_resumed() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "tool-live-queued",
            TaskStatus::Queued,
            Some(TaskStage::Dispatching),
        );

        let res = call_task_resume(&rt, "tool-live-queued", None).await;

        assert!(res.ok, "live queued task must resume: {}", res.output);
        assert!(
            res.output.contains("\"resumed\":true"),
            "response shape must stay compatible (`resumed`): {}",
            res.output
        );
        assert_eq!(
            journal_kind_count(&rt, "tool-live-queued", "task.resumed"),
            1,
            "legal resume must append exactly one task.resumed entry"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    // BUG-0040 exercises the public dispatcher against real, isolated task journals. The
    // scheduler gate prevents model turns from racing the routing assertions.
    struct Bug0040Runtime {
        rt: Arc<KernelRuntime>,
        dir: std::path::PathBuf,
    }

    impl Bug0040Runtime {
        fn new() -> Self {
            let (rt, dir) = isolated_runtime();
            rt.write_state().startup_inference_gate.paused = true;
            let fixture = Self { rt, dir };
            fixture.install("bug-0040-caller", TaskStatus::Running, &[]);
            fixture
        }

        fn append(&self, tid: &str, kind: &str, data: serde_json::Value) {
            let data: BTreeMap<String, serde_json::Value> =
                serde_json::from_value(data).expect("journal event object");
            self.rt.store.append(&self.rt.store.journal_path(tid), kind, data)
                .expect("persist fixture event");
            let snap = self.rt.store.rebuild_task_snapshot(tid).expect("replay fixture");
            self.rt.cache_task_snapshot(tid, snap);
        }

        fn install(&self, tid: &str, status: TaskStatus, deps: &[&str]) {
            self.append(tid, "task.created", json!({
                "title": format!("Title {tid}"),
                "directive": format!("original directive for {tid}"),
                "projectId": "p-bug-0040",
                "parentTaskId": "bug-0040-parent",
                "creatorId": "p-bug-0040:explicit",
                "agentKey": "p-bug-0040:implicit",
                "currentOwner": "p-bug-0040:implicit",
                "dependsOn": deps,
                "writeScope": ["src/bug_0040.rs"],
            }));
            match status {
                TaskStatus::Created => {}
                TaskStatus::Queued => self.append(tid, "task.queued", json!({})),
                TaskStatus::Running => self.append(tid, "task.started", json!({})),
                TaskStatus::Waiting => self.append(tid, "task.waiting", json!({
                    "question": "fixture waiting", "askedBy": "p-bug-0040:explicit"
                })),
                TaskStatus::Blocked => self.append(tid, "task.blocked", json!({
                    "reason": "fixture blocked"
                })),
                TaskStatus::ReadyForReview => self.append(tid, "task.handoff", json!({
                    "toOwner": "p-bug-0040:explicit", "stage": "ready_for_review"
                })),
                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed => {
                    self.append(tid, "task.closed", json!({"outcome": status}));
                }
            }
            if status == TaskStatus::Running {
                self.rt.write_state().active.insert(tid.to_string());
            }
            assert_eq!(self.rt.get_task(tid).unwrap().snapshot.status, status);
        }

        fn evidence(&self, tid: &str) -> (Vec<u8>, serde_json::Value) {
            (
                std::fs::read(self.rt.store.journal_path(tid)).expect("read real journal"),
                serde_json::to_value(self.rt.read_state().tasks.get(tid).unwrap())
                    .expect("serialize cached task"),
            )
        }

        fn assert_directive_consumed(&self, tid: &str, directive: &str) {
            let persisted = self.rt.store.rebuild_task_snapshot(tid).expect("replay target");
            let cached = self.rt.get_task(tid).unwrap().snapshot;
            assert!(persisted.directive.ends_with(directive), "{}", persisted.directive);
            assert_eq!(cached.directive, persisted.directive);
            let holder = cached.current_owner.clone().expect("fixture owner");
            let (messages, _) = self.rt.assemble_turn_context(
                tid, &cached, &holder, ha_types::ConsoleAgentRole::Implicit,
            );
            assert!(
                messages.iter().any(|m| m.content == persisted.directive)
                    || messages.iter().any(|m| m.content.contains(directive)),
                "the targeted task must consume its persisted directive: {messages:?}"
            );
        }

        async fn update_raw(
            &self,
            caller: &str,
            arguments: BTreeMap<String, serde_json::Value>,
        ) -> ha_types::ToolResult {
            let call = ToolCall { call_id: "bug-0040-update".into(), name: "task.update".into(), arguments };
            let snap = self.rt.get_task(caller).unwrap().snapshot;
            self.rt.handle_kernel_tool(caller, &snap, "p-bug-0040:implicit", &call, &[])
                .await.expect("public task.update dispatcher must handle the call")
        }

        async fn update_as(&self, caller: &str, tid: &str, fields: serde_json::Value) -> ha_types::ToolResult {
            let mut arguments: BTreeMap<String, serde_json::Value> =
                serde_json::from_value(fields).expect("tool arguments");
            arguments.entry("taskId".to_string())
                .or_insert_with(|| json!(tid));
            self.update_raw(caller, arguments).await
        }

        async fn update(&self, tid: &str, fields: serde_json::Value) -> ha_types::ToolResult {
            self.update_as("bug-0040-caller", tid, fields).await
        }
    }

    impl Drop for Bug0040Runtime {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).expect("remove isolated BUG-0040 data root");
        }
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_running_queue_rejects_existing_dependent_without_writes() {
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Running, &[]);
        f.install("target-b", TaskStatus::Queued, &["target-a"]);
        let a = f.evidence("target-a");
        let b = f.evidence("target-b");
        let task_count = f.rt.read_state().tasks.len();
        for directive in ["first correction", "second correction", "third correction"] {
            let res = f.update("target-a", json!({
                "deliveryMode": "queue", "directive": directive,
                "title": "must not write", "progressNote": "must not write"
            })).await;
            assert!(!res.ok, "unsupported running queue must fail: {}", res.output);
            assert!(res.output.contains("target-a") && res.output.contains("queue"), "{}", res.output);
            assert_eq!(f.evidence("target-a"), a, "rejected target must not change");
            assert_eq!(f.evidence("target-b"), b, "dependent journal/directive/ownership must not change");
            assert_eq!(f.rt.read_state().tasks.len(), task_count);
        }
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_running_queue_does_not_create_followup() {
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Running, &[]);
        let a = f.evidence("target-a");
        let task_count = f.rt.read_state().tasks.len();
        let res = f.update("target-a", json!({"deliveryMode": "queue", "directive": "correction"})).await;
        assert!(!res.ok, "queue must not silently create another task: {}", res.output);
        assert_eq!(f.evidence("target-a"), a);
        assert_eq!(f.rt.read_state().tasks.len(), task_count);
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_running_waiting_queue_metadata_only_rejects_without_writes() {
        for status in [TaskStatus::Running, TaskStatus::Waiting] {
            for fields in [
                json!({"deliveryMode": "queue"}),
                json!({"deliveryMode": "queue", "directive": "   "}),
                json!({
                    "deliveryMode": "queue",
                    "title": "must not write",
                    "progressNote": "must not write"
                }),
            ] {
                let f = Bug0040Runtime::new();
                f.install("target-a", status, &[]);
                f.install("target-b", TaskStatus::Queued, &["target-a"]);
                let a = f.evidence("target-a");
                let b = f.evidence("target-b");
                let task_count = f.rt.read_state().tasks.len();
                let res = f.update("target-a", fields).await;
                assert!(
                    !res.ok && res.output.contains("target-a") && res.output.contains("queue"),
                    "Running/Waiting explicit queue must fail before metadata writes: status={status:?}, output={}",
                    res.output
                );
                assert_eq!(f.evidence("target-a"), a, "target Journal/state must stay unchanged");
                assert_eq!(f.evidence("target-b"), b, "dependent Journal/state must stay unchanged");
                assert_eq!(f.rt.read_state().tasks.len(), task_count);
            }
        }
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_editable_directives_stay_on_each_requested_task() {
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Created, &[]);
        f.install("target-b", TaskStatus::Queued, &["target-a"]);
        for mode in ["queue", "steer"] {
            for (target, other) in [("target-a", "target-b"), ("target-b", "target-a")] {
                for directive in ["first targeted correction", "second targeted correction"] {
                    let peer = f.evidence(other);
                    let owner = f.rt.get_task(target).unwrap().snapshot.current_owner;
                    let epoch = f.rt.get_task(target).unwrap().snapshot.owner_epoch;
                    let res = f.update(target, json!({"deliveryMode": mode, "directive": directive})).await;
                    assert!(res.ok, "{}", res.output);
                    let out: serde_json::Value = serde_json::from_str(&res.output).unwrap();
                    assert_eq!(out["taskId"], target);
                    f.assert_directive_consumed(target, directive);
                    assert_eq!(f.rt.get_task(target).unwrap().snapshot.current_owner, owner);
                    assert_eq!(f.rt.get_task(target).unwrap().snapshot.owner_epoch, epoch);
                    assert_eq!(f.evidence(other), peer, "the other task must remain byte-for-byte unchanged");
                }
            }
        }
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_steer_targets_each_running_or_waiting_task() {
        for status in [TaskStatus::Running, TaskStatus::Waiting] {
            for (target, other) in [("target-a", "target-b"), ("target-b", "target-a")] {
                let f = Bug0040Runtime::new();
                f.install("target-a", status, &[]);
                f.install("target-b", status, &["target-a"]);
                let peer = f.evidence(other);
                let res = f.update(target, json!({"deliveryMode": "steer", "directive": "steer requested target"})).await;
                assert!(res.ok, "{}", res.output);
                let out: serde_json::Value = serde_json::from_str(&res.output).unwrap();
                assert_eq!(out["taskId"], target);
                assert_eq!(out["steered"], true);
                f.assert_directive_consumed(target, "steer requested target");
                assert_eq!(f.evidence(other), peer, "steer must not mutate the dependency or dependent");
                assert!(f.rt.read_task_journal_tail(target, 100).iter().any(|e| e.kind == "checkpoint" && e.data.get("outcome") == Some(&json!("stopped"))),
                    "steer must use the standard stop/checkpoint operation");
            }
        }
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_title_only_preserves_requested_id_and_peer() {
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Running, &[]);
        f.install("target-b", TaskStatus::Queued, &["target-a"]);
        for (target, other) in [("target-a", "target-b"), ("target-b", "target-a")] {
            let peer = f.evidence(other);
            let res = f.update(target, json!({"title": "edited title"})).await;
            assert!(res.ok, "{}", res.output);
            let out: serde_json::Value = serde_json::from_str(&res.output).unwrap();
            assert_eq!(out["taskId"], target);
            let journal = f.rt.read_task_journal_tail(target, 100);
            assert_eq!(journal.last().unwrap().data.get("title"), Some(&json!("edited title")));
            assert_eq!(f.evidence(other), peer);
        }
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_unsupported_directive_states_and_modes_are_explicit() {
        for status in [TaskStatus::Blocked, TaskStatus::ReadyForReview, TaskStatus::Succeeded, TaskStatus::Stopped, TaskStatus::Failed] {
            let f = Bug0040Runtime::new();
            f.install("target-a", status, &[]);
            f.install("target-b", TaskStatus::Queued, &["target-a"]);
            let a = f.evidence("target-a");
            let b = f.evidence("target-b");
            for mode in ["queue", "steer"] {
                let res = f.update("target-a", json!({
                    "deliveryMode": mode, "directive": "must not write", "title": "must not write"
                })).await;
                assert!(!res.ok && res.output.contains("target-a"), "{}", res.output);
                assert_eq!(f.evidence("target-a"), a);
                assert_eq!(f.evidence("target-b"), b);
            }
        }
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Queued, &[]);
        let before = f.evidence("target-a");
        let res = f.update("target-a", json!({"deliveryMode": "invalid", "directive": "must not write"})).await;
        assert!(!res.ok && res.output.contains("invalid"), "{}", res.output);
        assert_eq!(f.evidence("target-a"), before);
        f.append("target-a", "task.archived", json!({}));
        let before = f.evidence("target-a");
        let res = f.update("target-a", json!({"deliveryMode": "queue", "directive": "must not write"})).await;
        assert!(!res.ok && res.output.contains("target-a"), "{}", res.output);
        assert_eq!(f.evidence("target-a"), before);
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_invalid_task_id_never_rewrites_current_task() {
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Running, &[]);
        f.install("target-b", TaskStatus::Queued, &["target-a"]);
        let caller = f.evidence("bug-0040-caller");
        let a = f.evidence("target-a");
        let b = f.evidence("target-b");
        let mut cases: Vec<BTreeMap<String, serde_json::Value>> = vec![BTreeMap::new()];
        for bad in [json!(7), json!(" "), json!(""), json!(["target-a"]), json!(null)] {
            let mut args: BTreeMap<String, serde_json::Value> = BTreeMap::new();
            args.insert("taskId".into(), bad);
            args.insert("directive".into(), json!("must not write"));
            cases.push(args);
        }
        for args in cases {
            let res = f.update_raw("bug-0040-caller", args).await;
            assert!(!res.ok && res.output.contains("taskId"), "{}", res.output);
        }
        assert_eq!(f.evidence("bug-0040-caller"), caller, "caller must not absorb the update");
        assert_eq!(f.evidence("target-a"), a);
        assert_eq!(f.evidence("target-b"), b);
        assert_eq!(f.rt.read_state().tasks.len(), 3);
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_saved_live_context_consumes_queued_directive() {
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Queued, &[]);
        f.install("target-b", TaskStatus::Queued, &["target-a"]);
        let target = f.rt.get_task("target-a").unwrap().snapshot;
        let ctx = crate::LiveTurnContext {
            holder: "p-bug-0040:implicit".into(),
            role: ha_types::ConsoleAgentRole::Implicit,
            workspace_cwd: target.workspace_cwd.clone(),
            checkpoint_count: 0,
            seen_journal_len: f.rt.store.replay(&f.rt.store.journal_path("target-a")).len(),
            messages: vec![ha_types::ModelMessage {
                role: ha_types::MessageRole::User,
                content: "original directive for target-a".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            }],
        };
        f.rt.save_live_turn_context("target-a", ctx);
        let peer = f.evidence("target-b");
        let res = f.update("target-a", json!({"deliveryMode": "queue", "directive": "new directive"})).await;
        assert!(res.ok, "{}", res.output);
        let out: serde_json::Value = serde_json::from_str(&res.output).unwrap();
        assert_eq!(out["taskId"], "target-a");
        assert_eq!(f.evidence("target-b"), peer, "the dependent must not change");
        let persisted = f.rt.store.rebuild_task_snapshot("target-a").expect("replay target");
        assert!(persisted.directive.ends_with("new directive"), "{}", persisted.directive);
        let journal_tail = f.rt.read_task_journal_tail("target-a", 100);
        let kinds: Vec<&str> = journal_tail.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(
            kinds.iter().filter(|k| **k == "task.updated").count(), 1,
            "the update must produce exactly one task.updated event: {kinds:?}"
        );
        assert!(
            !kinds.iter().any(|k| *k == "task.input"),
            "a plain directive update must not replay as a user decision: {kinds:?}"
        );
        // ONE real assembly: it takes the retained live context and must both keep the old
        // prefix byte-identical AND surface the new directive from the `task.updated` event.
        let (messages, _) = f.rt.assemble_turn_context(
            "target-a",
            &f.rt.get_task("target-a").unwrap().snapshot,
            &"p-bug-0040:implicit".to_string(),
            ha_types::ConsoleAgentRole::Implicit,
        );
        assert_eq!(
            messages[0].content, "original directive for target-a",
            "the retained live prefix must stay byte-identical: {messages:?}"
        );
        assert!(
            messages.iter().any(|m| m.content.contains("new directive")),
            "the resumed turn must consume the new directive: {messages:?}"
        );
        assert!(!f.rt.read_state().live_turn_contexts.contains_key("target-a"),
            "the assembly consumed the in-memory live context");
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_queued_directive_update_keeps_control_fields() {
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Queued, &[]);
        f.install("target-b", TaskStatus::Queued, &["target-a"]);
        f.append("target-a", "task.blocked", json!({
            "reason": "awaiting approval",
            "proxyAgent": "p-bug-0040:explicit",
            "approval": {
                "approvalId": "bug-0040-approval",
                "kind": "permission",
                "reason": "awaiting approval",
                "requestedBy": "p-bug-0040:implicit",
                "originInitiator": "p-bug-0040:explicit",
                "currentApprover": "p-bug-0040:explicit",
                "requiresHuman": false,
                "createdAt": "2026-12-07T14:28:19Z"
            }
        }));
        let before = f.rt.store.rebuild_task_snapshot("target-a").expect("control snapshot");
        assert_eq!(before.status, TaskStatus::Blocked, "fixture must reach a blocked control state");
        assert!(before.pending_approval.is_some(), "fixture must carry pending_approval");
        assert!(before.waiting_question.is_some(), "fixture must carry waiting_question");

        let peer = f.evidence("target-b");
        let peer_owner = f.rt.get_task("target-b").unwrap().snapshot.current_owner;
        let res = f.update("target-a", json!({"deliveryMode": "queue", "directive": "directive while blocked"})).await;
        assert!(!res.ok && res.output.contains("target-a"),
            "a blocked task cannot take an in-place directive update: {}", res.output);

        let after = f.rt.store.rebuild_task_snapshot("target-a").expect("control snapshot");
        assert_eq!(after.pending_approval, before.pending_approval, "pending_approval must not be cleared");
        assert_eq!(after.pending_ask, before.pending_ask);
        assert_eq!(after.waiting_question, before.waiting_question);
        assert_eq!(after.executor_notice, before.executor_notice);
        assert_eq!(after.current_owner, before.current_owner);
        assert_eq!(after.directive, before.directive);
        assert_eq!(f.evidence("target-b"), peer);
        assert_eq!(f.rt.get_task("target-b").unwrap().snapshot.current_owner, peer_owner);
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_interleaved_update_reaches_deterministic_resume() {
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Queued, &[]);
        f.install("target-b", TaskStatus::Queued, &["target-a"]);
        let target = f.rt.get_task("target-a").unwrap().snapshot;
        let journal_len = f.rt.store.replay(&f.rt.store.journal_path("target-a")).len();
        let ctx = crate::LiveTurnContext {
            holder: "p-bug-0040:implicit".into(),
            role: ha_types::ConsoleAgentRole::Implicit,
            workspace_cwd: target.workspace_cwd.clone(),
            checkpoint_count: 0,
            seen_journal_len: journal_len,
            messages: vec![ha_types::ModelMessage {
                role: ha_types::MessageRole::User,
                content: "original directive for target-a".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            }],
        };
        f.rt.save_live_turn_context("target-a", ctx);

        // Interleaving: the update commits and publishes BEFORE the resumed turn captures its
        // journal window and task snapshot. The next assembly must see the latest directive.
        let res = f.update("target-a", json!({"deliveryMode": "queue", "directive": "interleaved directive"})).await;
        assert!(res.ok, "{}", res.output);
        let post_update = f.rt.store.rebuild_task_snapshot("target-a").expect("post-update snapshot");
        assert!(post_update.directive.ends_with("interleaved directive"));
        let journal_tail = f.rt.read_task_journal_tail("target-a", 100);
        let kinds: Vec<&str> = journal_tail.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(
            kinds.iter().filter(|k| **k == "task.updated").count(), 1,
            "the update must commit exactly one task.updated event: {kinds:?}"
        );
        assert!(
            !kinds.iter().any(|k| *k == "task.input"),
            "a plain directive update must not replay as a user decision: {kinds:?}"
        );
        let post_update_len = f.rt.store.replay(&f.rt.store.journal_path("target-a")).len();
        let peer = f.evidence("target-b");

        let (messages, reported_len) = f.rt.assemble_turn_context(
            "target-a",
            &post_update,
            &"p-bug-0040:implicit".to_string(),
            ha_types::ConsoleAgentRole::Implicit,
        );
        assert_eq!(reported_len, post_update_len);
        assert_eq!(messages[0].content, "original directive for target-a",
            "the retained live prefix must stay byte-identical: {messages:?}");
        let new_hits = messages.iter().filter(|m| m.content.contains("interleaved directive")).count();
        assert_eq!(new_hits, 1, "the resumed turn must see the latest directive exactly once: {messages:?}");
        assert_eq!(f.evidence("target-b"), peer);
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_resumed_window_delivers_all_updates_in_order() {
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Queued, &[]);
        let target = f.rt.get_task("target-a").unwrap().snapshot;
        let holder = "p-bug-0040:implicit".to_string();
        let role = ha_types::ConsoleAgentRole::Implicit;
        let (initial_messages, bound) = f
            .rt
            .assemble_turn_context("target-a", &target, &holder, role);
        f.rt.save_live_turn_context(
            "target-a",
            crate::LiveTurnContext {
                holder: holder.clone(),
                role,
                workspace_cwd: target.workspace_cwd.clone(),
                checkpoint_count: 0,
                seen_journal_len: bound,
                messages: initial_messages,
            },
        );

        let directives: Vec<String> = (1..=9).map(|i| format!("window directive {i}")).collect();
        for directive in &directives {
            let res = f.update(
                "target-a",
                json!({"deliveryMode": "queue", "directive": directive}),
            ).await;
            assert!(res.ok, "queued update must commit: {}", res.output);
        }
        let current = f.rt.get_task("target-a").unwrap().snapshot;
        let (messages, consumed_bound) = f.rt.assemble_turn_context(
            "target-a",
            &current,
            &holder,
            role,
        );
        let joined = messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let mut previous = 0;
        for directive in &directives {
            let position = joined
                .find(directive)
                .unwrap_or_else(|| panic!("resumed window must deliver {directive}: {messages:?}"));
            assert!(position >= previous, "task.updated entries must retain Journal order");
            previous = position;
        }
        assert_eq!(
            joined.matches("[任务指令更新 @").count(),
            directives.len(),
            "every resumed task.updated entry must enter messages"
        );
        assert_eq!(
            consumed_bound,
            f.rt.store.replay(&f.rt.store.journal_path("target-a")).len(),
            "cursor advances only after the whole window was rendered"
        );
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_fresh_order_keeps_newest_directive_last() {
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Queued, &[]);
        // A snapshot captured BEFORE the update commits: the caller of `run_task` reads
        // `state.tasks` first, so this stale snapshot is a real production shape.
        let stale_snap = f.rt.get_task("target-a").unwrap().snapshot;
        let first = f.update("target-a", json!({"deliveryMode": "queue", "directive": "first update"})).await;
        assert!(first.ok, "{}", first.output);
        let second = f.update("target-a", json!({"deliveryMode": "queue", "directive": "second update"})).await;
        assert!(second.ok, "{}", second.output);

        // Case 1: STALE snapshot (captured before both updates). The newest committed directive
        // must still be visible AND ordered last.
        f.rt.clear_live_turn_context("target-a");
        let (stale_msgs, _) = f.rt.assemble_turn_context(
            "target-a",
            &stale_snap,
            &"p-bug-0040:implicit".to_string(),
            ha_types::ConsoleAgentRole::Implicit,
        );
        let stale_joined = stale_msgs
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\u{0}\n");
        assert!(
            stale_snap.directive.ends_with("original directive for target-a"),
            "fixture must really pass the pre-update snapshot: {}",
            stale_snap.directive
        );
        let stale_newest = stale_joined
            .rfind("second update")
            .expect("the stale-snapshot turn must still receive the newest directive");
        if let Some(stale_old) = stale_joined.rfind("first update") {
            assert!(
                stale_old < stale_newest,
                "a superseded directive must never be ordered after the newest one: {stale_joined}"
            );
        }

        // Case 2: CURRENT snapshot (already carries the newest directive). A superseded historical
        // update must never be appended after it; the prefix already states the newest instruction.
        let current = f.rt.get_task("target-a").unwrap().snapshot;
        assert!(current.directive.ends_with("second update"), "{}", current.directive);
        let (cur_msgs, _) = f.rt.assemble_turn_context(
            "target-a",
            &current,
            &"p-bug-0040:implicit".to_string(),
            ha_types::ConsoleAgentRole::Implicit,
        );
        let cur_joined = cur_msgs
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\u{0}\n");
        let cur_newest = cur_joined
            .rfind("second update")
            .expect("the prefix must carry the newest directive");
        if let Some(cur_old) = cur_joined.rfind("first update") {
            assert!(
                cur_old < cur_newest,
                "a superseded directive must never follow the newest prefix directive: {cur_joined}"
            );
        }
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_identical_directive_twice_consumes_each_entry() {
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Queued, &[]);
        let target = f.rt.get_task("target-a").unwrap().snapshot;
        let bound = f.rt.store.replay(&f.rt.store.journal_path("target-a")).len();
        f.rt.save_live_turn_context("target-a", crate::LiveTurnContext {
            holder: "p-bug-0040:implicit".into(),
            role: ha_types::ConsoleAgentRole::Implicit,
            workspace_cwd: target.workspace_cwd.clone(),
            checkpoint_count: 0,
            seen_journal_len: bound,
            messages: vec![ha_types::ModelMessage {
                role: ha_types::MessageRole::User,
                content: "original directive for target-a".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            }],
        });

        // Two successful commits of the SAME text are two distinct entries.
        for _ in 0..2 {
            let res = f.update("target-a", json!({"deliveryMode": "queue", "directive": "repeat me"})).await;
            assert!(res.ok, "{}", res.output);
        }
        let (first_messages, first_bound) = f.rt.assemble_turn_context(
            "target-a",
            &f.rt.get_task("target-a").unwrap().snapshot,
            &"p-bug-0040:implicit".to_string(),
            ha_types::ConsoleAgentRole::Implicit,
        );
        // Count consumption by ENTRY marker, not by text: the origin-anchor prefix nests an
        // already-anchored directive (pre-existing baseline behaviour, out of BUG-0040 scope),
        // so raw text occurrence is not a valid entry counter. Two committed entries must
        // surface as two update markers; text equality must never merge them into one.
        let joined = first_messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let consumed = joined.matches("[任务指令更新 @").count();
        assert_eq!(
            consumed, 2,
            "each committed entry must be consumed, never deduplicated by text: {first_messages:?}"
        );
        let committed = f
            .rt
            .read_task_journal_tail("target-a", 100)
            .iter()
            .filter(|e| {
                e.kind == "task.updated"
                    && e.data
                        .get("directive")
                        .and_then(|v| v.as_str())
                        .map(|d| d.contains("repeat me"))
                        .unwrap_or(false)
            })
            .count();
        assert_eq!(committed, 2, "the fixture must really commit two identical directives");

        // Persist with the assembled bound, then assemble again: no replay of consumed entries.
        f.rt.save_live_turn_context("target-a", crate::LiveTurnContext {
            holder: "p-bug-0040:implicit".into(),
            role: ha_types::ConsoleAgentRole::Implicit,
            workspace_cwd: target.workspace_cwd.clone(),
            checkpoint_count: 0,
            seen_journal_len: first_bound,
            messages: first_messages,
        });
        // Second assembly reuses the retained live prefix, so the already-consumed block stays
        // in the prefix. What must NOT happen is a further append: the count must not grow.
        let (next_messages, _) = f.rt.assemble_turn_context(
            "target-a",
            &f.rt.get_task("target-a").unwrap().snapshot,
            &"p-bug-0040:implicit".to_string(),
            ha_types::ConsoleAgentRole::Implicit,
        );
        let next_joined = next_messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            next_joined.matches("[任务指令更新 @").count(),
            2,
            "already-consumed entries must not be re-appended: {next_messages:?}"
        );
    }

    #[tokio::test]
    async fn task_update_tool_bug_0040_self_update_cannot_bypass_running_delivery_guard() {
        let f = Bug0040Runtime::new();
        f.install("target-a", TaskStatus::Running, &[]);
        f.install("target-b", TaskStatus::Queued, &["target-a"]);
        let a = f.evidence("target-a");
        let b = f.evidence("target-b");
        for mode in ["queue", "steer"] {
            let res = f.update_as("target-a", "target-a", json!({"deliveryMode": mode, "directive": "must not write"})).await;
            assert!(!res.ok && res.output.contains("target-a"), "{}", res.output);
            assert_eq!(f.evidence("target-a"), a);
            assert_eq!(f.evidence("target-b"), b);
        }
    }
}
