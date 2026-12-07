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
                match self.enqueue(tid) {
                    Ok(()) => Some(ok(json!({ "resumed": true, "taskId": tid, "previousStatus": existing.snapshot.status }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "task.update" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let Some(existing_task) = self.get_task(tid) else {
                    return Some(err(format!("unknown task: {tid}")));
                };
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
                let update_mode = call
                    .arguments
                    .get("deliveryMode")
                    .or_else(|| call.arguments.get("delivery_mode"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase());
                let is_currently_running = matches!(
                    existing_task.snapshot.status,
                    ha_types::TaskStatus::Running | ha_types::TaskStatus::Waiting
                );
                // If target is Running and caller provides a new directive:
                // - deliveryMode="queue": append a follow-up queued task behind `tid` without interrupting;
                // - deliveryMode="steer" (or default): actually preempt & steer `tid` immediately!
                if is_currently_running && tid != task_id {
                    if let Some(dir_text) = new_directive {
                        if update_mode.as_deref() == Some("queue") {
                            let raw_for_title = new_directive_raw.unwrap_or(dir_text);
                            let follow_title = call
                                .arguments
                                .get("title")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                                .unwrap_or_else(|| {
                                    let clean_line = raw_for_title
                                        .lines()
                                        .map(str::trim)
                                        .find(|l| !l.is_empty() && !l.starts_with("[原始需求锚点"))
                                        .unwrap_or(raw_for_title);
                                    format!(
                                        "后续排队：{}",
                                        clean_line.chars().take(48).collect::<String>()
                                    )
                                });
                            // Idempotency guard: if a Created/Queued follow-up task already exists
                            // behind `tid` under the same parent & write_scope, update it in place
                            // instead of spawning duplicate clones that stall on write_scope mutex.
                            let existing_queued_followup = {
                                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                                st.tasks.values().find_map(|t| {
                                    if !t.archived
                                        && t.stage != Some(TaskStage::Closed)
                                        && matches!(
                                            t.status,
                                            ha_types::TaskStatus::Created
                                                | ha_types::TaskStatus::Queued
                                        )
                                        && t.parent_task_id == existing_task.snapshot.parent_task_id
                                        && t.depends_on.iter().any(|d| d == tid)
                                        && t.write_scope == existing_task.snapshot.write_scope
                                    {
                                        Some(t.task_id.clone())
                                    } else {
                                        None
                                    }
                                })
                            };
                            if let Some(dup_id) = existing_queued_followup {
                                let mut um = std::collections::BTreeMap::new();
                                um.insert("updatedBy".into(), serde_json::Value::String(holder.to_string()));
                                um.insert("title".into(), serde_json::Value::String(follow_title));
                                um.insert("directive".into(), serde_json::Value::String(dir_text.to_string()));
                                if let Err(e) = self.store.append(
                                    &self.store.journal_path(&dup_id),
                                    "task.updated",
                                    um,
                                ) {
                                    return Some(err(e.to_string()));
                                }
                                if let Some(rebuilt) = self.store.rebuild_task_snapshot(&dup_id) {
                                    self.state
                                        .write()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .tasks
                                        .insert(dup_id.clone(), rebuilt);
                                }
                                self.broadcast_update(
                                    "task.updated",
                                    json!({ "taskId": dup_id, "dedupedQueuedFollowup": true }),
                                );
                                return Some(ok(json!({
                                    "updated": true,
                                    "deduped": true,
                                    "deliveryMode": "queue",
                                    "queuedAfterTaskId": tid,
                                    "taskId": dup_id,
                                    "editableInQueue": true,
                                })
                                .to_string()));
                            }
                            match self.create_task(
                                TaskCreateInput {
                                    title: follow_title,
                                    directive: dir_text.to_string(),
                                    project_id: existing_task.snapshot.project_id.clone(),
                                    parent_task_id: existing_task.snapshot.parent_task_id.clone(),
                                    ticket_id: existing_task.snapshot.ticket_id.clone(),
                                    creator_id: Some(holder.to_string()),
                                    initial_owner: existing_task.snapshot.agent_key.clone(),
                                    agent_key: existing_task.snapshot.agent_key.clone(),
                                    workspace_cwd: existing_task.snapshot.workspace_cwd.clone(),
                                    subagent_role: existing_task.snapshot.subagent_role,
                                    task_kind: existing_task.snapshot.task_kind,
                                    depends_on: vec![tid.to_string()],
                                    write_scope: existing_task.snapshot.write_scope.clone(),
                                    ..Default::default()
                                },
                                true,
                            ) {
                                Ok(created) => {
                                    return Some(ok(json!({
                                        "updated": true,
                                        "deliveryMode": "queue",
                                        "queuedAfterTaskId": tid,
                                        "taskId": created.snapshot.task_id,
                                        "editableInQueue": true,
                                    })
                                    .to_string()));
                                }
                                Err(e) => return Some(err(e.to_string())),
                            }
                        } else {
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
                }
                let edited_in_queue = matches!(
                    existing_task.snapshot.status,
                    ha_types::TaskStatus::Queued | ha_types::TaskStatus::Created
                );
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
                    if s != "closed" {
                        upd.insert("stage".into(), serde_json::Value::String(s.to_string()));
                    }
                }
                if let Err(e) = self.persist_task_update(tid, upd) {
                    return Some(err(e.to_string()));
                }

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
