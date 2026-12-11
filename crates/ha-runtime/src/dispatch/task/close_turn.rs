use super::*;

impl KernelRuntime {
    pub(crate) async fn handle_task_close_turn_tool(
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
                let preserve_ticket = call
                    .arguments
                    .get("preserveTicket")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if preserve_ticket {
                    let target_snap = self.get_task(tid).map(|t| t.snapshot);
                    let target_proj = target_snap.as_ref().and_then(|s| s.project_id.as_deref());
                    let bound_tid = target_snap.as_ref().and_then(|s| s.ticket_id.as_deref());
                    let active_tickets = self.list_structured_tickets(target_proj);
                    let has_active_ticket = active_tickets.iter().any(|t| {
                        matches!(
                            t.status,
                            ha_types::TicketStatus::Open
                                | ha_types::TicketStatus::Triaged
                                | ha_types::TicketStatus::InProgress
                        ) && (bound_tid.map(|b| b == t.ticket_id).unwrap_or(true))
                    });
                    let is_self_top_level = tid == task_id
                        && target_snap
                            .as_ref()
                            .is_some_and(|s| s.parent_task_id.is_none() && s.subagent_role.is_none());
                    let has_inflight_delegations = self.has_inflight_delegations(tid);
                    if let Err(msg) = ha_operators::fsm::evaluate_preserve_ticket_close_table(
                        ha_operators::fsm::PreserveTicketCloseFacts {
                            is_self_top_level,
                            has_active_ticket,
                            has_inflight_delegations,
                        },
                    ) {
                        return Some(err(msg));
                    }
                }
                let raw_summary = call
                    .arguments
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if raw_summary.is_empty() {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::MissingRequiredSummary,
                        "没有 summary 不可以停止/关闭任务：调用 task.close 必须提供非空 summary（说明目标、过程与结果），以写入最终 checkpoint 并推进显式会话总结。",
                    )));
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
                        return Some(err(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::LiveChildrenBlockClose,
                            &format!(
                                "拒绝过早关闭任务 {tid}：仍有 {} 尚未完成或收口。严禁在子任务（含独立 review）或跨项目 Ticket 尚在途时将父任务标为 succeeded 关闭；请等待所有回执返回后再验收关闭，或先显式停止/退回不再需要的在途项。",
                                parts.join("、")
                            ),
                        )));
                    }
                    if !preserve_ticket {
                        match self.check_review_receipt_gate(tid) {
                            Ok(Some(rec)) => {
                                verified_review_receipt_id = Some(rec.receipt_id);
                            }
                            Ok(None) => {}
                            Err(msg) => return Some(err(msg)),
                        }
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
                let holder_policy =
                    ha_operators::fsm::lookup_role_policy_for_key(holder, None, false);
                if tid == task_id && holder_policy.can_emit_user_chat {
                    self.append_task_conclusion_chat(raw_summary, holder, task_id);
                }
                let has_manager_authority = match holder_policy.close_authority_scope {
                    ha_operators::fsm::TaskCloseAuthorityScope::GlobalAdmin => true,
                    ha_operators::fsm::TaskCloseAuthorityScope::ProjectAdmin => {
                        let holder_proj = ha_types::project_id_from_agent_key(holder);
                        !holder_proj.is_empty()
                            && self
                                .get_task(tid)
                                .map(|t| self.task_belongs_to_project(&t.snapshot, holder_proj))
                                .unwrap_or(false)
                    }
                    ha_operators::fsm::TaskCloseAuthorityScope::SelfOrCreatorOnly => false,
                };
                let close_roles: &[ha_types::TaskAuthorityRole] = if has_manager_authority {
                    &[ha_types::TaskAuthorityRole::Admin]
                } else {
                    &[]
                };
                self.reconcile_plan_steps_on_terminal(tid, outcome);
                match task_close_op(&self.store, tid, holder, close_roles, outcome, summary) {
                    Ok(s) => {
                        self.apply_closed_task(tid, s.clone(), tid != task_id);
                        // If the closed top-level task was bound to a Ticket, resolve/reject the
                        // Ticket cleanly unless `preserveTicket: true` was explicitly requested
                        // (e.g. closing an isolated verification/adjudication task without mutating the business Ticket).
                        if !preserve_ticket && s.subagent_role.is_none() {
                            if let Some(ref bound_tkt) = s.ticket_id {
                                let is_rej = ha_operators::status_projection_op::is_rejected_outcome(outcome);
                                let _ = self.resolve_or_reject_ticket(
                                    bound_tkt,
                                    holder,
                                    is_rej,
                                    raw_summary,
                                );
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
                    Err(e @ ha_types::KernelError::TaskCloseForbidden { .. }) => {
                        Some(err(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::TaskCloseForbidden,
                            &e.to_string(),
                        )))
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "review.write_report" => {
                if snap.subagent_role != Some(ha_types::SubagentRole::Reviewer) {
                    return Some(err(
                        "权限契约拒绝：仅独立 Reviewer 子任务可调用 review.write_report 写入独立 .md 审查报告，执行方严禁伪造审查报告。".to_string(),
                    ));
                }
                let content = call
                    .arguments
                    .get("content")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if content.len() < ha_operators::review_op::MIN_REVIEW_REPORT_BYTES {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::InvalidInput,
                        &format!(
                            "review.write_report 拒绝空/过短内容：审查报告必须至少 {} 字节，包含核查文件、Gate 1 正确性实测证据、Gate 2 计划一致性核对及结论。",
                            ha_operators::review_op::MIN_REVIEW_REPORT_BYTES
                        ),
                    )));
                }
                let report_title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(snap.title.as_str());
                let reviews_dir = self.config.data_root.join("reviews");
                if let Err(e) = std::fs::create_dir_all(&reviews_dir) {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("创建审查报告目录失败：{e}"),
                    )));
                }
                let slug_src = snap
                    .ticket_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(task_id);
                let safe_slug: String = slug_src
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                            c
                        } else {
                            '-'
                        }
                    })
                    .collect();
                let filename = format!("{safe_slug}-{task_id}.md");
                let report_path = reviews_dir.join(&filename);
                let full_md = format!(
                    "# Review Report · {report_title}\n\n\
                     - Review Ticket: `{}`\n\
                     - Reviewer Task: `{task_id}`\n\
                     - Parent Task: `{}`\n\
                     - Reviewer Agent: `{holder}`\n\
                     - Generated At: `{}`\n\n\
                     ---\n\n\
                     {content}\n",
                    snap.ticket_id.as_deref().unwrap_or("N/A"),
                    snap.parent_task_id.as_deref().unwrap_or("N/A"),
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                );
                if let Err(e) = std::fs::write(&report_path, &full_md) {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("写入独立审查报告失败：{e}"),
                    )));
                }
                let abs_path = report_path.display().to_string();
                let mut ev_data = std::collections::BTreeMap::new();
                ev_data.insert("reportPath".into(), serde_json::Value::String(abs_path.clone()));
                if let Some(ref rtkt) = snap.ticket_id {
                    ev_data.insert("reviewTicketId".into(), serde_json::Value::String(rtkt.clone()));
                }
                let _ = self.store.append(
                    &self.store.journal_path(task_id),
                    "review.report_written",
                    ev_data,
                );
                Some(ok(json!({
                    "ok": true,
                    "reportPath": abs_path,
                    "reviewTicketId": snap.ticket_id,
                    "bytes": full_md.len(),
                })
                .to_string()))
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
                let raw_report_path = call
                    .arguments
                    .get("reportPath")
                    .or_else(|| call.arguments.get("reviewReportPath"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                // Hard Standalone Review Report Contract for independent Reviewer subagents:
                // Inline-only reviews are strictly rejected — Reviewer MUST write a standalone `.md`
                // report file (via `review.write_report`) and declare explicit `verdict` (`ok`|`rejected`).
                let is_reviewer_turn = snap.subagent_role == Some(ha_types::SubagentRole::Reviewer);
                let requires_review_report = snap
                    .dispatch_purpose
                    .as_ref()
                    .map(|dp| {
                        ha_operators::fsm::lookup_dispatch_purpose_policy(dp.kind)
                            .requires_review_report
                    })
                    .unwrap_or(true);
                let mut verified_review_report_path: Option<String> = None;
                if is_reviewer_turn && requires_review_report && outcome == "succeeded" {
                    let has_explicit_verdict = matches!(
                        explicit_verdict.as_deref(),
                        Some("ok" | "pass" | "passed" | "approved" | "approve" | "rejected" | "reject" | "failed" | "fail")
                    );
                    if !has_explicit_verdict {
                        return Some(err(
                            "独立 Review 契约拒绝：Reviewer 调用 turn.end 必须显式传入 verdict=\"ok\" 或 verdict=\"rejected\"。".to_string(),
                        ));
                    }
                    let written_report = self
                        .store
                        .replay(&self.store.journal_path(task_id))
                        .into_iter()
                        .rev()
                        .find(|e| e.kind == "review.report_written")
                        .and_then(|e| {
                            e.data
                                .get("reportPath")
                                .and_then(|v| v.as_str())
                                .map(ToString::to_string)
                        });
                    let Some(rp) = written_report else {
                        return Some(err(
                            "独立 Review 契约拒绝：严禁内联文本或引用无关文档代替审查报告！请先调用 review.write_report(content=\"...\") 生成独立 .md 审查报告文件，再在 turn.end 中传入 reportPath。".to_string(),
                        ));
                    };
                    if let Some(ref passed) = raw_report_path {
                        if passed.trim() != rp.trim() {
                            return Some(err(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                                &format!(
                                    "独立 Review 契约拒绝：turn.end 传入的 reportPath（`{passed}`）与 review.write_report 实际生成的独立报告路径（`{rp}`）不一致。"
                                ),
                            )));
                        }
                    }
                    match ha_operators::review_op::validate_review_report_file(&rp) {
                        Ok(valid_path) => verified_review_report_path = Some(valid_path),
                        Err(msg) => return Some(err(msg)),
                    }
                }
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
                let is_design_agent = snap.is_design_member();
                let holder_turn_policy = ha_operators::fsm::lookup_role_policy_for_key(
                    holder,
                    snap.subagent_role,
                    is_design_agent,
                );
                if !should_rollback
                    && outcome == "succeeded"
                    && holder_turn_policy.requires_review_receipt_on_turn_end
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
                let is_memory_background = snap.dispatch_purpose.as_ref().is_some_and(|dp| {
                    ha_operators::fsm::lookup_dispatch_purpose_policy(dp.kind).is_memory_background
                }) || holder_turn_policy.self_closes_on_turn_end;
                let has_agent_creator = snap
                    .creator_id
                    .as_deref()
                    .map(|c| !c.trim().is_empty() && c != holder && c != "user")
                    .unwrap_or(false)
                    || is_memory_background;
                let has_parent_task = snap
                    .parent_task_id
                    .as_deref()
                    .map(|p| !p.trim().is_empty())
                    .unwrap_or(false)
                    || snap.subagent_role.is_some();
                let has_inflight = self.has_inflight_delegations(task_id);
                let all_proj_tickets = self.list_structured_tickets(snap.project_id.as_deref());
                let bound_tid = snap.ticket_id.as_deref().filter(|s| !s.trim().is_empty());
                let active_holder_ticket = all_proj_tickets.iter().find(|t| {
                    matches!(
                        t.status,
                        ha_types::TicketStatus::Open
                            | ha_types::TicketStatus::Triaged
                            | ha_types::TicketStatus::InProgress
                    ) && (bound_tid.map_or(false, |btid| t.ticket_id == btid)
                        || (bound_tid.is_none()
                            && t.assignee_agent_key == holder
                            && t.linked_task_id
                                .as_deref()
                                .map(|s| s.trim().is_empty())
                                .unwrap_or(true)))
                });
                let effective_tid =
                    bound_tid.or_else(|| active_holder_ticket.map(|t| t.ticket_id.as_str()));
                // Bug-Ticket-Implicit driver conservation: an Explicit Agent carrying an
                // unresolved Bug CANNOT stop (`turn.end`) unless an Implicit/downstream Ticket
                // or inflight delegation is actively driving the Bug forward.
                let holder_is_explicit = holder_turn_policy.blocks_unresolved_bug_on_turn_end;
                let linked_ticket_for_bug = active_holder_ticket.or_else(|| {
                    bound_tid.and_then(|btid| all_proj_tickets.iter().find(|t| t.ticket_id == btid))
                });
                let has_unresolved_bug_without_implicit_driver = if holder_is_explicit
                    && !has_inflight
                {
                    if let Some(tkt) = linked_ticket_for_bug.filter(|t| !t.bug_ids.is_empty()) {
                        let proj_bugs = self.list_bugs(snap.project_id.as_deref(), None, true);
                        let has_unresolved_bug = tkt.bug_ids.iter().any(|bid| {
                            proj_bugs.iter().any(|b| {
                                b.bug_id.eq_ignore_ascii_case(bid)
                                    && !matches!(
                                        b.status,
                                        ha_types::BugStatus::Resolved
                                            | ha_types::BugStatus::Closed
                                    )
                            })
                        });
                        if has_unresolved_bug {
                            let has_downstream_active_ticket = all_proj_tickets.iter().any(|ot| {
                                ot.ticket_id != tkt.ticket_id
                                    && ot.assignee_agent_key != holder
                                    && matches!(
                                        ot.status,
                                        ha_types::TicketStatus::Open
                                            | ha_types::TicketStatus::Triaged
                                            | ha_types::TicketStatus::InProgress
                                    )
                                    && ot.bug_ids.iter().any(|b| {
                                        tkt.bug_ids.iter().any(|tb| tb.eq_ignore_ascii_case(b))
                                    })
                            });
                            !has_downstream_active_ticket
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                };
                if let Err(msg) = ha_operators::fsm::evaluate_turn_end_conservation_table(
                    ha_operators::fsm::TurnEndConservationFacts {
                        should_rollback,
                        is_design_agent,
                        outcome_is_succeeded: outcome == "succeeded",
                        is_closed: snap.stage == Some(TaskStage::Closed),
                        has_parent_or_subagent: has_parent_task,
                        has_agent_creator,
                        has_active_ticket: active_holder_ticket.is_some(),
                        active_ticket_id: effective_tid,
                        has_inflight_delegations: has_inflight,
                        has_unresolved_bug_without_implicit_driver,
                    },
                ) {
                    return Some(err(msg));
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
                        return Some(err(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::OperationFailed,
                            &format!("checkpoint.rollback 落盘失败：{e}"),
                        )));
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
                        return Some(err(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::OperationFailed,
                            &format!("checkpoint 落盘失败：{e}"),
                        )));
                    }
                    let _ = self.store.ensure_hierarchical_checkpoint_index(
                        task_id,
                        0,
                        self.config.context_window_tokens,
                    );
                    let has_inflight_children = self.has_inflight_delegations(task_id);
                    if holder_turn_policy.self_closes_on_turn_end {
                        // Independent Memory Agent & Design panelist tasks self-close cleanly
                        // upon turn.end without waking Explicit/CEO or leaving orphan ReadyForReview.
                        self.reconcile_plan_steps_on_terminal(task_id, &outcome);
                        if let Ok(closed_mem) = task_close_op(
                            &self.store,
                            task_id,
                            "admin",
                            &[],
                            &outcome,
                            Some(&user_summary),
                        ) {
                            self.cache_task_snapshot_and_dequeue(task_id, closed_mem);
                        }
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": task_id, "closed": true, "outcome": outcome }),
                        );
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
                        self.dequeue_task(task_id);
                        // Reconcile any remaining open plan steps before returning ownership
                        self.reconcile_plan_steps_on_terminal(task_id, &outcome);
                        // Return ownership back to creator FIRST so Reviewer ReviewReceipt is minted
                        // cleanly using the typed `explicit_verdict` directly (no outcome hack).
                        let _ = self.return_ownership_to_creator_with_report(
                            task_id,
                            snap,
                            holder,
                            &outcome,
                            explicit_verdict.as_deref(),
                            &user_summary,
                            verified_review_report_path.as_deref(),
                        );
                        // Record mandatory return summary on the bound hierarchical Ticket/Sub-Ticket:
                        // for top-level ticket-bound tasks, route through `resolve_or_reject_ticket`
                        // so Bug propagation, SSE broadcast, and originator wakeup are never bypassed.
                        if let Some(ref bound_tkt) = snap.ticket_id {
                            let is_rej = ha_operators::status_projection_op::is_rejected_outcome(outcome.as_str());
                            if snap.subagent_role.is_none() {
                                let _ = self.resolve_or_reject_ticket(
                                    bound_tkt,
                                    holder,
                                    is_rej,
                                    &user_summary,
                                );
                            } else {
                                let _ = self.close_sub_ticket(
                                    bound_tkt,
                                    holder,
                                    is_rej,
                                    &user_summary,
                                );
                            }
                        }
                    }
                }
                // Strict Issuer-Only User Display Law: ONLY Explicit / CEO agents (the user-facing
                // ticket holder) may emit "assistant" summary bubbles to user chat. Non-explicit
                // agents (Implicit / Sub-agents / Memory) return their summary to their issuer
                // and NEVER directly display as "assistant" in the Explicit/CEO user chat.
                if !user_summary.trim().is_empty() && holder_turn_policy.can_emit_user_chat {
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
