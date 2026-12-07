use super::*;

impl KernelRuntime {
    pub(super) async fn handle_task_close_turn_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
        turn_file_changes: &[FileChangeRecord],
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
            "task.close" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let outcome = call
                    .arguments
                    .get("outcome")
                    .and_then(|v| v.as_str())
                    .unwrap_or("succeeded");
                let raw_summary = call
                    .arguments
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if raw_summary.is_empty() {
                    return Some(err(
                        "没有 summary 不可以停止/关闭任务：调用 task.close 必须提供非空 summary（说明目标、过程与结果），以写入最终 checkpoint 并推进显式会话总结。"
                            .to_string(),
                    ));
                }
                let summary = Some(raw_summary);
                // Guard against premature parent closure while child tasks (e.g., independent review)
                // or outgoing cross-project tickets are still live/in-flight.
                let mut verified_review_receipt_id: Option<String> = None;
                if outcome == "succeeded" {
                    let live_kids = self.live_child_ids(tid);
                    let live_tickets = self.live_outgoing_ticket_ids(tid);
                    if !live_kids.is_empty() || !live_tickets.is_empty() {
                        let mut parts = Vec::new();
                        if !live_kids.is_empty() {
                            parts.push(format!(
                                "{} 个在途子任务（{}）",
                                live_kids.len(),
                                live_kids.join(", ")
                            ));
                        }
                        if !live_tickets.is_empty() {
                            parts.push(format!(
                                "{} 个未结案跨项目 Ticket（{}）",
                                live_tickets.len(),
                                live_tickets.join(", ")
                            ));
                        }
                        return Some(err(format!(
                            "拒绝过早关闭任务 {tid}：仍有 {} 尚未完成或收口。严禁在子任务（含独立 review）或跨项目 Ticket 尚在途时将父任务标为 succeeded 关闭；请等待所有回执返回后再验收关闭，或先显式停止/退回不再需要的在途项。",
                            parts.join("、")
                        )));
                    }
                    match self.check_review_receipt_gate(tid) {
                        Ok(Some(rec)) => {
                            verified_review_receipt_id = Some(rec.receipt_id);
                        }
                        Ok(None) => {}
                        Err(msg) => return Some(err(msg)),
                    }
                }
                self.record_dispatch_event(
                    tid,
                    None,
                    None,
                    holder,
                    None,
                    None,
                    None,
                    "task.close",
                    outcome,
                    verified_review_receipt_id.as_deref(),
                    Some(raw_summary),
                );
                // Live-Turn Checkpoint + Summary Law: ALWAYS commit a 3-layer final checkpoint on
                // `tid` (whether closing self or closing a delegated task) and advance the
                // Explicit/CEO session conversation with the non-empty summary.
                let fc = if tid == task_id {
                    turn_file_changes
                } else {
                    &[]
                };
                self.ensure_terminal_checkpoint_and_summary(
                    tid,
                    outcome,
                    Some(raw_summary),
                    "完成本轮收口校验并执行 task.close 交付关闭",
                    fc,
                );
                if tid == task_id
                    && matches!(
                        ha_types::ConsoleAgentRole::from_agent_key(holder),
                        ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                    )
                {
                    self.append_task_conclusion_chat(raw_summary, holder, task_id);
                }
                let caller_role = ha_types::ConsoleAgentRole::from_agent_key(holder);
                let has_manager_authority = match caller_role {
                    ha_types::ConsoleAgentRole::Ceo => true,
                    ha_types::ConsoleAgentRole::Explicit => {
                        let holder_proj = ha_types::project_id_from_agent_key(holder);
                        !holder_proj.is_empty()
                            && self
                                .get_task(tid)
                                .map(|t| self.task_belongs_to_project(&t.snapshot, holder_proj))
                                .unwrap_or(false)
                    }
                    _ => false,
                };
                let close_roles: &[ha_types::TaskAuthorityRole] = if has_manager_authority {
                    &[ha_types::TaskAuthorityRole::Admin]
                } else {
                    &[]
                };
                self.reconcile_plan_steps_on_terminal(tid, outcome);
                match task_close_op(&self.store, tid, holder, close_roles, outcome, summary) {
                    Ok(s) => {
                        // The close event is on the Journal, but memory/index reconciliation is not:
                        // reporting success here would hand the caller a "closed" task whose run
                        // slot and snapshot still say otherwise. Propagate instead of pretending.
                        if let Err(e) = self.apply_closed_task(tid, tid != task_id) {
                            return Some(err(format!(
                                "任务 {tid} 已写入关闭事件，但状态提交失败（{e}）；运行位与快照可能不一致，请重试或由管理员核对"
                            )));
                        }
                        // If the closed top-level task was bound to a Ticket, resolve/reject the
                        // Ticket cleanly so linked Bugs and originator callbacks never stall.
                        if s.subagent_role.is_none() {
                            if let Some(ref bound_tkt) = s.ticket_id {
                                let is_rej = matches!(outcome, "failed" | "stopped");
                                if let Err(e) = self.resolve_or_reject_ticket(
                                    bound_tkt,
                                    holder,
                                    is_rej,
                                    raw_summary,
                                ) {
                                    return Some(err(format!("Ticket {bound_tkt} 收口失败：{e}")));
                                }
                            }
                        }
                        self.cascade_close_reviewed_children(tid, outcome);
                        let _ = self.activate_memory_agent_for_closed_task(&s, outcome);
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": tid, "closed": true, "outcome": outcome }),
                        );
                        self.notify_dag_reevaluation(tid, "task_closed");
                        let _ = self.inspect_task_anomalies();
                        self.drain_queue();
                        Some(ok(json!(s).to_string()))
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "turn.end" => {
                let outcome = call
                    .arguments
                    .get("outcome")
                    .and_then(|v| v.as_str())
                    .unwrap_or("succeeded")
                    .to_string();
                let explicit_verdict = call
                    .arguments
                    .get("verdict")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase());
                let raw_summary = call
                    .arguments
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if raw_summary.is_empty() {
                    return Some(err(
                        "交还 Ticket/任务时必须携带非空 summary 字段（包含目标、结果与证据），严禁空摘要交回。"
                            .to_string(),
                    ));
                }
                let summary = raw_summary.to_string();
                let user_summary = call
                    .arguments
                    .get("userSummary")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&summary)
                    .to_string();
                let ckpt_title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .or(Some(summary.as_str()));
                if let (Some(pid), Some(auto_name)) = (
                    snap.project_id.as_deref(),
                    ha_operators::intake_op::derive_auto_project_name(
                        ckpt_title,
                        None,
                        &snap.title,
                    ),
                ) {
                    self.auto_rename_project_if_unlocked(pid, &auto_name);
                }
                let should_rollback = call
                    .arguments
                    .get("shouldRollback")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                // Mandatory Reviewer Runtime Receipt Gate: for any Coding/Debug task (or task with
                // writeScope / file_changes), the Implicit Orchestrator MUST obtain a runtime-minted
                // `ReviewReceipt` (`verdict == "ok"`) from an independent `reviewer` before final
                // `turn.end(succeeded)`.
                // IMPORTANT: When this task still has live in-flight children/tickets
                // (`has_inflight_delegations`), `turn.end` enters Delegated Standby (it does NOT
                // finalize or return ownership) — NEVER block standby waiting on its own children!
                if !should_rollback
                    && outcome == "succeeded"
                    && ha_types::ConsoleAgentRole::from_agent_key(holder)
                        == ha_types::ConsoleAgentRole::Implicit
                    && !self.has_inflight_delegations(task_id)
                {
                    if let Err(msg) = self.check_review_receipt_gate(task_id) {
                        return Some(err(msg));
                    }
                }
                // Execution Authority Conservation Law: before a task is closed, execution authority
                // must ALWAYS have a live receiver (another agent via handoff/child task/ticket,
                // an agent creator_id on return, or the human user via ask.user/permission.request).
                // Note: creator_id == "user" is NOT a valid silent turn.end target — returning to the
                // human user MUST go through ask.user(options) or task.close.
                let has_agent_creator = snap
                    .creator_id
                    .as_deref()
                    .map(|c| !c.trim().is_empty() && c != holder && c != "user")
                    .unwrap_or(false);
                let has_parent_task = snap
                    .parent_task_id
                    .as_deref()
                    .map(|p| !p.trim().is_empty())
                    .unwrap_or(false)
                    || snap.subagent_role.is_some();
                if !should_rollback
                    && !has_agent_creator
                    && !has_parent_task
                    && snap.stage != Some(TaskStage::Closed)
                    && !self.has_inflight_delegations(task_id)
                {
                    return Some(err(
                        "执行权守恒拒绝停机：当前任务尚未关闭（stage != closed），且没有任何在途子任务、未结案 Ticket 或其他 Agent 接收方（执行权仍在你手中）。你不能静默停下来，必须选择以下合法出口之一：1) 若仍有执行工作，用 task.create / task.handoff / ticket.create 移交执行权；2) 若需用户确认、验收或授权，用 ask.user(question, options=[...]) 将执行权移交给用户；3) 若目标已全部达成且无需用户确认，用 task.close(taskId, outcome=\"succeeded\", summary=\"...\") 正式关闭任务。".to_string(),
                    ));
                }
                if should_rollback {
                    let mut rb = std::collections::BTreeMap::new();
                    rb.insert(
                        "checkpointId".into(),
                        serde_json::Value::String(format!(
                            "rb-{}",
                            &uuid::Uuid::new_v4().simple().to_string()[..8]
                        )),
                    );
                    if let Some(parent_cid) = call
                        .arguments
                        .get("rollbackToCheckpointId")
                        .and_then(|v| v.as_str())
                        .or_else(|| snap.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()))
                    {
                        rb.insert(
                            "parentCheckpointId".into(),
                            serde_json::Value::String(parent_cid.to_string()),
                        );
                    }
                    rb.insert(
                        "reason".into(),
                        serde_json::Value::String(
                            call.arguments
                                .get("rollbackReason")
                                .and_then(|v| v.as_str())
                                .unwrap_or("探索回退")
                                .to_string(),
                        ),
                    );
                    if let Some(p) = call.arguments.get("purpose").and_then(|v| v.as_str()) {
                        rb.insert("purpose".into(), serde_json::Value::String(p.to_string()));
                    }
                    rb.insert("summary".into(), serde_json::Value::String(summary.clone()));
                    if let Err(e) = self.store.append(
                        &self.store.journal_path(task_id),
                        "checkpoint.rollback",
                        rb,
                    ) {
                        return Some(err(format!("checkpoint.rollback 落盘失败：{e}")));
                    }
                } else {
                    if let Err(e) = commit_checkpoint(
                        &self.store,
                        task_id,
                        CommitCheckpointInput {
                            outcome: outcome.clone(),
                            summary: summary.clone(),
                            turn_count: snap.turn_count + 1,
                            compressed: Some(CompressedCheckpoint {
                                summary: summary.clone(),
                                purpose: call
                                    .arguments
                                    .get("purpose")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string),
                                process: call
                                    .arguments
                                    .get("process")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string),
                                result: call
                                    .arguments
                                    .get("result")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string),
                                key_facts: Vec::new(),
                                artifacts: Vec::new(),
                                file_changes: turn_file_changes.to_vec(),
                            }),
                            recovery_state: None,
                        },
                    ) {
                        return Some(err(format!("checkpoint 落盘失败：{e}")));
                    }
                    let _ = self.store.ensure_hierarchical_checkpoint_index(
                        task_id,
                        0,
                        self.config.context_window_tokens,
                    );
                    let has_inflight_children = self.has_inflight_delegations(task_id);
                    if ha_types::ConsoleAgentRole::from_agent_key(holder)
                        == ha_types::ConsoleAgentRole::Memory
                    {
                        // Independent Memory Agent audit tasks self-close cleanly upon turn.end
                        // without waking Explicit/CEO or leaving orphan ReadyForReview items.
                        self.reconcile_plan_steps_on_terminal(task_id, &outcome);
                        if let Ok(closed_mem) = task_close_op(
                            &self.store,
                            task_id,
                            "admin",
                            &[],
                            &outcome,
                            Some(&user_summary),
                        ) {
                            // Keep the closed snapshot in memory (as the previous
                            // `cache_task_snapshot_and_dequeue` did) so the self-closed Memory task
                            // stays visible on lists; the funnel persists that snapshot and clears
                            // every run-slot artefact in one step.
                            drop(closed_mem);
                            if let Err(e) = self.apply_closed_task(task_id, true) {
                                // The reviewer turn already ended; keep this task-scoped failure
                                // visible instead of broadcasting a closed event that never landed.
                                eprintln!(
                                    "[close_turn] memory self-close commit failed for {task_id}: {e}"
                                );
                                self.broadcast_update(
                                    "task.state_anomaly",
                                    json!({
                                        "taskId": task_id,
                                        "reason": "memory_self_close_commit_failed",
                                        "error": e.to_string(),
                                    }),
                                );
                                return Some(err(format!(
                                    "Memory 自关闭已写入关闭事件，但状态提交失败（{e}）；请重试或由管理员核对 {task_id}"
                                )));
                            }
                            self.broadcast_update(
                                "task.updated",
                                json!({ "taskId": task_id, "closed": true, "outcome": outcome }),
                            );
                        } else if let Err(e) = task_close_op(
                            &self.store,
                            task_id,
                            "admin",
                            &[],
                            &outcome,
                            Some(&user_summary),
                        ) {
                            return Some(err(format!("Memory 自关闭失败：{e}")));
                        }
                    } else if has_inflight_children {
                        // Delegated Standby Law: when this parent task still has live/in-flight
                        // child tasks or open tickets, ending this coordination turn MUST NOT mark
                        // the task `ready_for_review`, MUST NOT resolve its bound ticket, and MUST
                        // NOT return ownership prematurely. It remains in delegated standby until
                        // its children finish and wake the parent for final acceptance.
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": task_id, "standbyWaitingChildren": true }),
                        );
                    } else {
                        // Ensure finished task is immediately removed from pending queue so parent
                        // `has_inflight_delegations` accurately reflects that this child has completed.
                        if let Err(e) = self.dequeue_task(task_id) {
                            return Some(err(format!("任务 {task_id} 出队提交失败：{e}；未完成本轮交还")));
                        }
                        // Reconcile any remaining open plan steps before returning ownership
                        self.reconcile_plan_steps_on_terminal(task_id, &outcome);
                        // Return ownership back to creator FIRST so Reviewer ReviewReceipt is minted
                        // cleanly using the typed `explicit_verdict` directly (no outcome hack).
                        if let Err(e) = self.return_ownership_to_creator(
                            task_id,
                            snap,
                            holder,
                            &outcome,
                            explicit_verdict.as_deref(),
                            &user_summary,
                        ) {
                            return Some(err(format!("任务 {task_id} 所有权交还失败：{e}；请核对持久化状态后重试")));
                        }
                        // Record mandatory return summary on the bound hierarchical Ticket/Sub-Ticket:
                        // for top-level ticket-bound tasks, route through `resolve_or_reject_ticket`
                        // so Bug propagation, SSE broadcast, and originator wakeup are never bypassed.
                        if let Some(ref bound_tkt) = snap.ticket_id {
                            let is_rej = matches!(outcome.as_str(), "failed" | "stopped");
                            if snap.subagent_role.is_none() {
                                if let Err(e) = self.resolve_or_reject_ticket(
                                    bound_tkt,
                                    holder,
                                    is_rej,
                                    &user_summary,
                                ) {
                                    return Some(err(format!("Ticket {bound_tkt} 收口失败：{e}")));
                                }
                            } else {
                                let mut tdata = std::collections::BTreeMap::new();
                                tdata.insert(
                                    "ticketId".into(),
                                    serde_json::Value::String(bound_tkt.clone()),
                                );
                                tdata.insert(
                                    "actor".into(),
                                    serde_json::Value::String(holder.to_string()),
                                );
                                tdata.insert(
                                    "summary".into(),
                                    serde_json::Value::String(user_summary.clone()),
                                );
                                tdata.insert(
                                    if is_rej { "reason" } else { "resolution" }.into(),
                                    serde_json::Value::String(user_summary.clone()),
                                );
                                let _ = self.store.append(
                                    &self.tickets_journal_path(),
                                    if is_rej {
                                        "ticket.rejected"
                                    } else {
                                        "ticket.resolved"
                                    },
                                    tdata,
                                );
                            }
                        }
                    }
                }
                // Strict Issuer-Only User Display Law: ONLY Explicit / CEO agents (the user-facing
                // ticket holder) may emit "assistant" summary bubbles to user chat. Non-explicit
                // agents (Implicit / Sub-agents / Memory) return their summary to their issuer
                // and NEVER directly display as "assistant" in the Explicit/CEO user chat.
                if !user_summary.trim().is_empty()
                    && matches!(
                        ha_types::ConsoleAgentRole::from_agent_key(holder),
                        ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                    )
                {
                    self.append_chat("assistant", &user_summary, Some(holder), Some(task_id), &[]);
                }
                let standby_waiting_children =
                    !should_rollback && self.has_inflight_delegations(task_id);
                let returned_to = if !should_rollback && !standby_waiting_children {
                    snap.creator_id.as_deref().filter(|c| *c != holder)
                } else {
                    None
                };
                Some(ok(json!({
                    "committed": true,
                    "outcome": outcome,
                    "standbyWaitingChildren": standby_waiting_children,
                    "returnedToCreator": returned_to,
                })
                .to_string()))
            }
            _ => None,
        }
    }
}
